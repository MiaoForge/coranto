use std::fs;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::WorktreeError;

const MAX_SLUG_PREFIX_LEN: usize = 48;

/// Resolves the default isolated worktree root: `~/.coranto/wt`.
pub fn default_worktree_root() -> Result<PathBuf, WorktreeError> {
    let Some(home) = std::env::var_os("HOME") else {
        return Err(WorktreeError::InvalidConfig(
            "cannot determine HOME directory; specify --worktree-root".to_owned(),
        ));
    };
    let home_path = PathBuf::from(home);
    if !home_path.is_absolute() {
        return Err(WorktreeError::InvalidConfig(
            "HOME directory must be an absolute path; specify --worktree-root".to_owned(),
        ));
    }
    Ok(home_path.join(".coranto").join("wt"))
}

/// Produces a readable, filesystem-safe, collision-resistant single path
/// segment derived from `raw`.
///
/// The returned segment contains only ASCII `[A-Za-z0-9._-]`, never starts
/// with `.` or `-`, never contains `..`, and appends an 8-hex SHA-256 suffix
/// so distinct inputs (e.g. `foo/bar` vs `foo-bar`) never map to the same dir.
pub fn sanitize_segment(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len().min(MAX_SLUG_PREFIX_LEN));
    let mut last_was_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            if slug.len() < MAX_SLUG_PREFIX_LEN {
                slug.push(ch.to_ascii_lowercase());
            }
            last_was_sep = false;
        } else if !last_was_sep && !slug.is_empty() && slug.len() < MAX_SLUG_PREFIX_LEN {
            slug.push('_');
            last_was_sep = true;
        }
    }
    let trimmed = slug.trim_matches(|c| c == '_' || c == '-' || c == '.');
    let prefix = if trimmed.is_empty() { "item" } else { trimmed };

    let digest = Sha256::digest(raw.as_bytes());
    let hex = hex::encode(digest);
    format!("{prefix}-{}", &hex[..8])
}

/// Strictly validates a git ref or commit expression to block option injection
/// and traversal syntax.
pub fn validate_git_ref(raw: &str) -> Result<String, WorktreeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(WorktreeError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "must be non-empty and at most 200 bytes".to_owned(),
        });
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') {
        return Err(WorktreeError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "must not start with '-' or '.'".to_owned(),
        });
    }
    if trimmed.contains("..") || trimmed.contains(':') || trimmed.contains('\0') {
        return Err(WorktreeError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "contains forbidden sequence ('..', ':', or NUL)".to_owned(),
        });
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-' | b'~' | b'^'))
    {
        return Err(WorktreeError::InvalidGitRef {
            git_ref: raw.to_owned(),
            reason: "contains illegal characters".to_owned(),
        });
    }
    Ok(trimmed.to_owned())
}

/// Computes `<wt_root>/<sanitized_repo>/<sanitized_item_id>` and verifies no
/// traversal components appear.
pub fn build_worktree_path(
    wt_root: &Path,
    repo_key: &str,
    item_id: &str,
) -> Result<PathBuf, WorktreeError> {
    if wt_root.as_os_str().is_empty() || !wt_root.is_absolute() {
        return Err(WorktreeError::InvalidConfig(format!(
            "worktree root `{}` must be an absolute path",
            wt_root.display()
        )));
    }
    let repo_seg = sanitize_segment(repo_key);
    let item_seg = sanitize_segment(item_id);
    Ok(wt_root.join(repo_seg).join(item_seg))
}

/// Creates `root` (and missing parents) with mode `0700` on Unix and refuses
/// if `root` itself is a symlink.
pub fn ensure_worktree_root(wt_root: &Path) -> Result<PathBuf, WorktreeError> {
    if wt_root.as_os_str().is_empty() || !wt_root.is_absolute() {
        return Err(WorktreeError::InvalidConfig(format!(
            "worktree root `{}` must be an absolute path",
            wt_root.display()
        )));
    }
    if wt_root
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(WorktreeError::PathEscape {
            root: wt_root.to_path_buf(),
            path: wt_root.to_path_buf(),
            reason: "worktree root must not contain '..' components".to_owned(),
        });
    }
    match fs::symlink_metadata(wt_root) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(WorktreeError::PathEscape {
                root: wt_root.to_path_buf(),
                path: wt_root.to_path_buf(),
                reason: "worktree root must not be a symlink".to_owned(),
            });
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(WorktreeError::InvalidConfig(format!(
                "worktree root `{}` exists and is not a directory",
                wt_root.display()
            )));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            create_dir_all_private(wt_root)?;
        }
        Err(err) => return Err(WorktreeError::Io(err)),
    }
    Ok(fs::canonicalize(wt_root)?)
}

/// Creates a subdirectory strictly inside an already-verified canonical root,
/// refusing symlink components anywhere below `canonical_root`.
pub fn ensure_subdir_within_root(
    canonical_root: &Path,
    subdir: &Path,
) -> Result<PathBuf, WorktreeError> {
    let verified = verify_path_within_root(canonical_root, subdir)?;
    if let Ok(meta) = fs::symlink_metadata(&verified) {
        if meta.file_type().is_symlink() {
            return Err(WorktreeError::PathEscape {
                root: canonical_root.to_path_buf(),
                path: verified,
                reason: "refusing symlink directory inside worktree root".to_owned(),
            });
        }
        if !meta.is_dir() {
            return Err(WorktreeError::InvalidConfig(format!(
                "worktree parent path `{}` is not a directory",
                verified.display()
            )));
        }
        return Ok(verified);
    }

    let rel = verified
        .strip_prefix(canonical_root)
        .map_err(|_| WorktreeError::PathEscape {
            root: canonical_root.to_path_buf(),
            path: verified.clone(),
            reason: "target is outside worktree root".to_owned(),
        })?;
    let mut cur = canonical_root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return Err(WorktreeError::PathEscape {
                root: canonical_root.to_path_buf(),
                path: verified.clone(),
                reason: "unexpected path component inside worktree root".to_owned(),
            });
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(WorktreeError::PathEscape {
                    root: canonical_root.to_path_buf(),
                    path: cur,
                    reason: "symlink component detected inside worktree root".to_owned(),
                });
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(WorktreeError::InvalidConfig(format!(
                    "path `{}` is not a directory",
                    cur.display()
                )));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                create_private_dir(&cur)?;
            }
            Err(err) => return Err(WorktreeError::Io(err)),
        }
    }
    verify_path_within_root(canonical_root, &cur)
}

/// Strictly verifies that `target` is a strict descendant of `wt_root` with:
/// - absolute path and no `..` traversal components,
/// - no symlink component at `wt_root` (if it exists) or anywhere strictly below it,
/// - canonicalized location (when existing) strictly inside canonicalized `wt_root`.
pub fn verify_path_within_root(wt_root: &Path, target: &Path) -> Result<PathBuf, WorktreeError> {
    if wt_root.as_os_str().is_empty() || !wt_root.is_absolute() {
        return Err(WorktreeError::PathEscape {
            root: wt_root.to_path_buf(),
            path: target.to_path_buf(),
            reason: "worktree root must be absolute".to_owned(),
        });
    }
    if target.as_os_str().is_empty() || !target.is_absolute() {
        return Err(WorktreeError::PathEscape {
            root: wt_root.to_path_buf(),
            path: target.to_path_buf(),
            reason: "target path must be absolute".to_owned(),
        });
    }
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(WorktreeError::PathEscape {
            root: wt_root.to_path_buf(),
            path: target.to_path_buf(),
            reason: "path traversal ('..') is forbidden".to_owned(),
        });
    }

    let root_meta = fs::symlink_metadata(wt_root);
    let (base_root, rel_opt) = match root_meta {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(WorktreeError::PathEscape {
                root: wt_root.to_path_buf(),
                path: target.to_path_buf(),
                reason: "worktree root must not be a symlink".to_owned(),
            });
        }
        Ok(_) => {
            let canon_root = fs::canonicalize(wt_root)?;
            let rel = target
                .strip_prefix(&canon_root)
                .ok()
                .or_else(|| target.strip_prefix(wt_root).ok())
                .map(Path::to_path_buf);
            (canon_root, rel)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let rel = target.strip_prefix(wt_root).ok().map(Path::to_path_buf);
            (wt_root.to_path_buf(), rel)
        }
        Err(err) => return Err(WorktreeError::Io(err)),
    };

    let Some(rel) = rel_opt else {
        return Err(WorktreeError::PathEscape {
            root: base_root,
            path: target.to_path_buf(),
            reason: "target is outside worktree root".to_owned(),
        });
    };

    let mut normal_parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => normal_parts.push(part),
            Component::CurDir => {}
            _ => {
                return Err(WorktreeError::PathEscape {
                    root: base_root,
                    path: target.to_path_buf(),
                    reason: "invalid path component below worktree root".to_owned(),
                });
            }
        }
    }
    if normal_parts.is_empty() {
        return Err(WorktreeError::PathEscape {
            root: base_root,
            path: target.to_path_buf(),
            reason: "target must be strictly inside worktree root, not the root itself".to_owned(),
        });
    }

    let mut cur = base_root.clone();
    let mut target_exists = false;
    for (idx, part) in normal_parts.iter().enumerate() {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(WorktreeError::PathEscape {
                    root: base_root,
                    path: cur,
                    reason: "symlink detected inside worktree root".to_owned(),
                });
            }
            Ok(_) => {
                if idx + 1 == normal_parts.len() {
                    target_exists = true;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Remaining components do not exist on disk yet; keep appending
                // lexically checked Normal components.
                for rest in &normal_parts[idx + 1..] {
                    cur.push(rest);
                }
                break;
            }
            Err(err) => return Err(WorktreeError::Io(err)),
        }
    }

    if target_exists {
        let canon_target = fs::canonicalize(&cur)?;
        if !canon_target.starts_with(&base_root) || canon_target == base_root {
            return Err(WorktreeError::PathEscape {
                root: base_root,
                path: canon_target,
                reason: "canonical target escapes worktree root".to_owned(),
            });
        }
        return Ok(canon_target);
    }

    Ok(cur)
}

/// Strictly verifies that `target` is a depth-2 leaf worktree directory
/// (`<wt_root>/<repo_seg>/<item_seg>`) with no traversal components and no
/// symlinks at `wt_root` or anywhere strictly below it.
pub fn verify_leaf_worktree_path(wt_root: &Path, target: &Path) -> Result<PathBuf, WorktreeError> {
    let verified = verify_path_within_root(wt_root, target)?;
    let base_root = match fs::symlink_metadata(wt_root) {
        Ok(_) => fs::canonicalize(wt_root)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => wt_root.to_path_buf(),
        Err(err) => return Err(WorktreeError::Io(err)),
    };
    let rel = verified
        .strip_prefix(&base_root)
        .map_err(|_| WorktreeError::PathEscape {
            root: base_root.clone(),
            path: verified.clone(),
            reason: "target is outside worktree root".to_owned(),
        })?;
    let mut depth = 0usize;
    for component in rel.components() {
        match component {
            Component::Normal(_) => depth += 1,
            _ => {
                return Err(WorktreeError::PathEscape {
                    root: base_root,
                    path: verified,
                    reason: "invalid path component below worktree root".to_owned(),
                });
            }
        }
    }
    if depth != 2 {
        return Err(WorktreeError::PathEscape {
            root: base_root,
            path: verified,
            reason: format!(
                "worktree target must be exactly depth 2 (<root>/<repo>/<item>), got depth {depth}"
            ),
        });
    }
    Ok(verified)
}

/// Calculates total apparent byte size inside `root` without following any
/// symlinks (preventing both double-counting and escaping outside `root`).
pub fn compute_dir_disk_bytes(root: &Path) -> Result<u64, WorktreeError> {
    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(WorktreeError::Io(err)),
    };
    if root_meta.file_type().is_symlink() {
        return Ok(root_meta.len());
    }
    if !root_meta.is_dir() {
        return Ok(root_meta.len());
    }

    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(WorktreeError::Io(err)),
        };
        for entry_res in entries {
            let entry = match entry_res {
                Ok(entry) => entry,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(WorktreeError::Io(err)),
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(WorktreeError::Io(err)),
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                // Count only the symlink entry itself; never follow targets.
                total = total.saturating_add(meta.len());
            } else if ft.is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

fn create_dir_all_private(dir: &Path) -> Result<(), WorktreeError> {
    let mut missing = Vec::new();
    let mut cursor = dir;
    while !cursor.as_os_str().is_empty() && fs::symlink_metadata(cursor).is_err() {
        missing.push(cursor.to_path_buf());
        match cursor.parent() {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    for path in missing.into_iter().rev() {
        create_private_dir(&path)?;
    }
    Ok(())
}

fn create_private_dir(dir: &Path) -> Result<(), WorktreeError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}
