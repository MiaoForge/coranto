use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{GuardrailError, GuardrailViolation};

const MAX_SYMLINK_HOPS: usize = 40;

/// Resolves `target` relative to `base_dir` (which itself must stay inside
/// `canonical_worktree`) and verifies that the resolved path remains strictly
/// confined within `canonical_worktree`.
///
/// Follows symlinks component-by-component using `symlink_metadata`, so both
/// dangling symlinks and nested non-existent leaf paths under symlinks are
/// accurately checked for escapes outside the worktree.
pub fn ensure_confined_path(
    canonical_worktree: &Path,
    base_dir: &Path,
    target: &Path,
) -> Result<PathBuf, GuardrailViolation> {
    if !canonical_worktree.is_absolute() {
        return Err(GuardrailViolation::PathEscape {
            requested: target.display().to_string(),
            resolved: String::new(),
            worktree: canonical_worktree.display().to_string(),
            reason: "canonical worktree root must be an absolute path".to_owned(),
        });
    }
    if target.as_os_str().is_empty() {
        return Err(GuardrailViolation::PathEscape {
            requested: String::new(),
            resolved: String::new(),
            worktree: canonical_worktree.display().to_string(),
            reason: "empty target path is not allowed".to_owned(),
        });
    }
    reject_nul_bytes(canonical_worktree, target)?;
    reject_nul_bytes(canonical_worktree, base_dir)?;

    let resolved_base = resolve_and_check_single(canonical_worktree, base_dir, "cwd/base")?;
    let candidate = if target.is_absolute() {
        target.to_path_buf()
    } else {
        resolved_base.join(target)
    };

    let resolved =
        resolve_with_symlinks(&candidate).map_err(|reason| GuardrailViolation::PathEscape {
            requested: target.display().to_string(),
            resolved: candidate.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason,
        })?;

    if !resolved.starts_with(canonical_worktree) {
        return Err(GuardrailViolation::PathEscape {
            requested: target.display().to_string(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: "resolved path escapes active review worktree".to_owned(),
        });
    }

    Ok(resolved)
}

/// Returns `true` when `resolved` is the worktree's `.git` file/directory, a
/// path nested beneath it, or (on Unix) an existing hard link sharing the same
/// `(dev, ino)` as `<worktree>/.git`. Protects the detached worktree gitfile
/// pointer and repository metadata from agent writes or deletes.
pub fn is_worktree_git_entry(canonical_worktree: &Path, resolved: &Path) -> bool {
    let git_entry = canonical_worktree.join(".git");
    if resolved == git_entry || resolved.starts_with(&git_entry) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(git_meta), Ok(target_meta)) = (
            fs::symlink_metadata(&git_entry),
            fs::symlink_metadata(resolved),
        ) {
            if git_meta.dev() == target_meta.dev() && git_meta.ino() == target_meta.ino() {
                return true;
            }
        }
    }
    false
}

fn resolve_and_check_single(
    canonical_worktree: &Path,
    path: &Path,
    label: &str,
) -> Result<PathBuf, GuardrailViolation> {
    if !path.is_absolute() {
        return Err(GuardrailViolation::PathEscape {
            requested: path.display().to_string(),
            resolved: path.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("{label} must be an absolute path inside the worktree"),
        });
    }
    let resolved =
        resolve_with_symlinks(path).map_err(|reason| GuardrailViolation::PathEscape {
            requested: path.display().to_string(),
            resolved: path.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason,
        })?;
    if !resolved.starts_with(canonical_worktree) {
        return Err(GuardrailViolation::PathEscape {
            requested: path.display().to_string(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: format!("{label} resolves outside active review worktree"),
        });
    }
    Ok(resolved)
}

fn reject_nul_bytes(canonical_worktree: &Path, path: &Path) -> Result<(), GuardrailViolation> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.contains(&0) {
        return Err(GuardrailViolation::PathEscape {
            requested: path.display().to_string(),
            resolved: String::new(),
            worktree: canonical_worktree.display().to_string(),
            reason: "path contains embedded NUL byte".to_owned(),
        });
    }
    Ok(())
}

/// Lexically normalizes `path` while dereferencing symlinks component-by-component.
/// Non-existent trailing components are preserved after resolving all existing
/// symlinked ancestors (including dangling symlinks).
pub(crate) fn resolve_with_symlinks(path: &Path) -> Result<PathBuf, String> {
    let mut queue: VecDeque<OsString> = VecDeque::new();
    let mut resolved = PathBuf::new();

    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => queue.push_back(prefix.as_os_str().to_os_string()),
            Component::RootDir => queue.push_back(OsString::from("/")),
            Component::CurDir => queue.push_back(OsString::from(".")),
            Component::ParentDir => queue.push_back(OsString::from("..")),
            Component::Normal(seg) => queue.push_back(seg.to_os_string()),
        }
    }

    let mut symlink_hops = 0usize;

    while let Some(raw_seg) = queue.pop_front() {
        if raw_seg == "/" {
            resolved = PathBuf::from("/");
            continue;
        }
        if raw_seg == "." {
            continue;
        }
        if raw_seg == ".." {
            // Do not pop past root; on POSIX `/..` is `/`.
            if resolved != Path::new("/") {
                resolved.pop();
            }
            continue;
        }

        let next = if resolved.as_os_str().is_empty() {
            PathBuf::from(&raw_seg)
        } else {
            resolved.join(&raw_seg)
        };

        match fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                symlink_hops += 1;
                if symlink_hops > MAX_SYMLINK_HOPS {
                    return Err("symlink loop exceeded maximum hop count".to_owned());
                }
                let link_target = fs::read_link(&next)
                    .map_err(|err| format!("failed to read symlink `{}`: {err}", next.display()))?;
                if link_target.as_os_str().as_encoded_bytes().contains(&0) {
                    return Err("symlink target contains embedded NUL byte".to_owned());
                }

                // Prepend link target components so remaining path segments
                // (including `..` or nested non-existent leaves) resolve against
                // the dereferenced target, matching POSIX resolution order.
                let mut target_parts: Vec<OsString> = Vec::new();
                for comp in link_target.components() {
                    match comp {
                        Component::Prefix(prefix) => {
                            target_parts.push(prefix.as_os_str().to_os_string());
                        }
                        Component::RootDir => target_parts.push(OsString::from("/")),
                        Component::CurDir => target_parts.push(OsString::from(".")),
                        Component::ParentDir => target_parts.push(OsString::from("..")),
                        Component::Normal(seg) => target_parts.push(seg.to_os_string()),
                    }
                }
                if link_target.is_absolute() {
                    resolved.clear();
                }
                for part in target_parts.into_iter().rev() {
                    queue.push_front(part);
                }
            }
            Ok(_) => {
                resolved = next;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                resolved = next;
            }
            Err(err) if err.kind() == io::ErrorKind::NotADirectory => {
                // An ancestor is a non-directory file (e.g. `file.rs/child`).
                // Preserve the remaining component lexically so containment can
                // still be evaluated without failing open.
                resolved = next;
            }
            Err(err) => {
                return Err(format!(
                    "failed to inspect path component `{}`: {err}",
                    next.display()
                ));
            }
        }
    }

    if resolved.as_os_str().is_empty() {
        return Err("path resolved to empty value".to_owned());
    }
    Ok(resolved)
}

/// Canonical worktree boundary shared by launch checks and file operations.
#[derive(Debug, Clone)]
pub struct WorktreePolicy {
    canonical_worktree: PathBuf,
}

impl WorktreePolicy {
    /// Creates a path policy confined to `worktree_root`.
    ///
    /// Canonicalizes `worktree_root` and rejects non-existent or non-directory
    /// roots so subsequent path checks always compare against a verified root.
    pub fn new(worktree_root: &Path) -> Result<Self, GuardrailError> {
        let canonical = fs::canonicalize(worktree_root).map_err(|err| {
            GuardrailError::InvalidConfig(format!(
                "cannot canonicalize worktree root `{}`: {err}",
                worktree_root.display()
            ))
        })?;
        let meta = fs::metadata(&canonical)?;
        if !meta.is_dir() {
            return Err(GuardrailError::InvalidConfig(format!(
                "worktree root `{}` is not a directory",
                canonical.display()
            )));
        }
        Ok(Self {
            canonical_worktree: canonical,
        })
    }

    pub fn worktree_root(&self) -> &Path {
        &self.canonical_worktree
    }

    pub fn resolve(&self, base: &Path, target: &Path) -> Result<PathBuf, GuardrailViolation> {
        ensure_confined_path(self.worktree_root(), base, target)
    }

    /// Protect the worktree gitfile, including aliases, on writes and deletes.
    pub fn resolve_write(&self, base: &Path, target: &Path) -> Result<PathBuf, GuardrailViolation> {
        let resolved = self.resolve(base, target)?;
        if is_worktree_git_entry(self.worktree_root(), &resolved) {
            return Err(GuardrailViolation::PathEscape {
                requested: target.display().to_string(),
                resolved: resolved.display().to_string(),
                worktree: self.worktree_root().display().to_string(),
                reason: "modifying or deleting worktree `.git` entry is forbidden".to_owned(),
            });
        }
        Ok(resolved)
    }
}
