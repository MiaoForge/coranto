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
/// symlinked worktree ancestors (e.g. `/tmp -> /private/tmp`) and nested
/// non-existent leaf paths under symlinks are accurately evaluated while
/// blocking `..` escapes and symlinks inside the worktree pointing outside.
pub fn ensure_confined_path(
    canonical_worktree: &Path,
    base_dir: &Path,
    target: &Path,
) -> Result<PathBuf, GuardrailViolation> {
    ensure_confined_path_inner(canonical_worktree, base_dir, target, true)
}

/// Same as [`ensure_confined_path`], but additionally fails closed if resolving
/// `target` traversed a dangling symlink (used by read-only review handlers).
pub fn ensure_confined_path_no_dangling(
    canonical_worktree: &Path,
    base_dir: &Path,
    target: &Path,
) -> Result<PathBuf, GuardrailViolation> {
    ensure_confined_path_inner(canonical_worktree, base_dir, target, false)
}

fn ensure_confined_path_inner(
    canonical_worktree: &Path,
    base_dir: &Path,
    target: &Path,
    allow_dangling_symlink: bool,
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

    let mut hops = 0usize;
    let mut followed_symlink = false;
    let resolved = resolve_confined_components(
        canonical_worktree,
        &candidate,
        &mut hops,
        &mut followed_symlink,
    )
    .map_err(|reason| GuardrailViolation::PathEscape {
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

    if !allow_dangling_symlink && followed_symlink && fs::symlink_metadata(&resolved).is_err() {
        return Err(GuardrailViolation::PathEscape {
            requested: target.display().to_string(),
            resolved: resolved.display().to_string(),
            worktree: canonical_worktree.display().to_string(),
            reason: "dangling symlink is not permitted in read-only mode".to_owned(),
        });
    }

    Ok(resolved)
}

/// Validates a repository-relative POSIX file path supplied by an agent or
/// Ensemble finding.
///
/// Rejects empty paths, NUL/control bytes, backslashes, absolute paths,
/// Windows drive prefixes, empty path segments, `.` alone, and `..` traversal.
pub fn validate_relative_repo_path(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("file_path must not be empty".to_owned());
    }
    if raw.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err("file_path must not contain NUL or control bytes".to_owned());
    }
    if raw.starts_with('/') || raw.contains('\\') {
        return Err("file_path must be a clean POSIX repository-relative path".to_owned());
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("file_path must not include a drive prefix".to_owned());
    }

    let mut clean_segments = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() {
            return Err("file_path must not contain empty path segments".to_owned());
        }
        if seg == ".." {
            return Err("file_path must not contain `..` traversal segments".to_owned());
        }
        if seg == "." {
            continue;
        }
        clean_segments.push(seg);
    }

    if clean_segments.is_empty() {
        return Err("file_path must point to a file".to_owned());
    }

    Ok(clean_segments.join("/"))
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
    let mut hops = 0usize;
    let mut followed = false;
    let resolved =
        resolve_with_symlinks_inner(path, &mut hops, &mut followed).map_err(|reason| {
            GuardrailViolation::PathEscape {
                requested: path.display().to_string(),
                resolved: path.display().to_string(),
                worktree: canonical_worktree.display().to_string(),
                reason,
            }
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
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn resolve_with_symlinks(path: &Path) -> Result<PathBuf, String> {
    let mut hops = 0usize;
    let mut followed = false;
    resolve_with_symlinks_inner(path, &mut hops, &mut followed)
}

/// Resolves `path` component-by-component while enforcing two invariants:
/// 1. Symlinked ancestors of `canonical_worktree` (e.g. `/tmp -> /private/tmp`)
///    are resolved freely before `entered_worktree` becomes true.
/// 2. Once resolution enters `canonical_worktree`, any `..` popping above it
///    or any symlink inside it whose fully-resolved target leaves it fails closed,
///    preventing intermediate escape-and-reenter bypasses.
fn resolve_confined_components(
    canonical_worktree: &Path,
    path: &Path,
    symlink_hops: &mut usize,
    followed_symlink: &mut bool,
) -> Result<PathBuf, String> {
    let mut queue: VecDeque<OsString> = VecDeque::new();
    let mut resolved = PathBuf::new();
    push_components(&mut queue, path);

    let mut entered_worktree = false;

    while let Some(raw_seg) = queue.pop_front() {
        if raw_seg == "/" {
            resolved = PathBuf::from("/");
            continue;
        }
        if raw_seg == "." {
            continue;
        }
        if raw_seg == ".." {
            if resolved != Path::new("/") {
                resolved.pop();
            }
            if entered_worktree && !resolved.starts_with(canonical_worktree) {
                return Err(format!(
                    "intermediate path `{}` escapes active review worktree `{}`",
                    resolved.display(),
                    canonical_worktree.display()
                ));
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
                *symlink_hops += 1;
                if *symlink_hops > MAX_SYMLINK_HOPS {
                    return Err("symlink loop exceeded maximum hop count".to_owned());
                }
                *followed_symlink = true;
                let link_target = fs::read_link(&next)
                    .map_err(|err| format!("failed to read symlink `{}`: {err}", next.display()))?;
                if link_target.as_os_str().as_encoded_bytes().contains(&0) {
                    return Err("symlink target contains embedded NUL byte".to_owned());
                }

                if entered_worktree {
                    // Resolve the symlink target in full (so symlinked ancestors in
                    // absolute targets like `/tmp/wt/sub` normalize cleanly) and
                    // require the target itself to stay inside `canonical_worktree`.
                    let target_base = if link_target.is_absolute() {
                        link_target
                    } else {
                        resolved.join(link_target)
                    };
                    let target_resolved =
                        resolve_with_symlinks_inner(&target_base, symlink_hops, followed_symlink)?;
                    if !target_resolved.starts_with(canonical_worktree) {
                        return Err(format!(
                            "symlink `{}` targets `{}` outside active review worktree `{}`",
                            next.display(),
                            target_resolved.display(),
                            canonical_worktree.display()
                        ));
                    }
                    resolved = target_resolved;
                } else {
                    // Still resolving caller prefix / possible symlinked ancestor.
                    let mut target_parts: Vec<OsString> = Vec::new();
                    collect_components(&mut target_parts, &link_target);
                    if link_target.is_absolute() {
                        resolved.clear();
                    }
                    for part in target_parts.into_iter().rev() {
                        queue.push_front(part);
                    }
                }
            }
            Ok(_) => {
                resolved = next;
                if resolved.starts_with(canonical_worktree) {
                    entered_worktree = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                resolved = next;
                if resolved.starts_with(canonical_worktree) {
                    entered_worktree = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotADirectory => {
                resolved = next;
                if resolved.starts_with(canonical_worktree) {
                    entered_worktree = true;
                }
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

fn resolve_with_symlinks_inner(
    path: &Path,
    symlink_hops: &mut usize,
    followed_symlink: &mut bool,
) -> Result<PathBuf, String> {
    let mut queue: VecDeque<OsString> = VecDeque::new();
    let mut resolved = PathBuf::new();
    push_components(&mut queue, path);

    while let Some(raw_seg) = queue.pop_front() {
        if raw_seg == "/" {
            resolved = PathBuf::from("/");
            continue;
        }
        if raw_seg == "." {
            continue;
        }
        if raw_seg == ".." {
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
                *symlink_hops += 1;
                if *symlink_hops > MAX_SYMLINK_HOPS {
                    return Err("symlink loop exceeded maximum hop count".to_owned());
                }
                *followed_symlink = true;
                let link_target = fs::read_link(&next)
                    .map_err(|err| format!("failed to read symlink `{}`: {err}", next.display()))?;
                if link_target.as_os_str().as_encoded_bytes().contains(&0) {
                    return Err("symlink target contains embedded NUL byte".to_owned());
                }

                let mut target_parts: Vec<OsString> = Vec::new();
                collect_components(&mut target_parts, &link_target);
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

fn push_components(queue: &mut VecDeque<OsString>, path: &Path) {
    for comp in path.components() {
        queue.push_back(component_to_os(comp));
    }
}

fn collect_components(parts: &mut Vec<OsString>, path: &Path) {
    for comp in path.components() {
        parts.push(component_to_os(comp));
    }
}

fn component_to_os(comp: Component<'_>) -> OsString {
    match comp {
        Component::Prefix(prefix) => prefix.as_os_str().to_os_string(),
        Component::RootDir => OsString::from("/"),
        Component::CurDir => OsString::from("."),
        Component::ParentDir => OsString::from(".."),
        Component::Normal(seg) => seg.to_os_string(),
    }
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

    /// Resolves `target` strictly inside the worktree while failing closed on
    /// dangling symlinks (suitable for read-only review handlers).
    pub fn resolve_read_only(
        &self,
        base: &Path,
        target: &Path,
    ) -> Result<PathBuf, GuardrailViolation> {
        ensure_confined_path_no_dangling(self.worktree_root(), base, target)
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
