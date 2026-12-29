use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::WorktreeError;

#[derive(Debug, Default)]
struct LeaseState {
    by_id: HashMap<String, usize>,
    by_path: HashMap<PathBuf, usize>,
    removing_ids: HashSet<String>,
    removing_paths: HashSet<PathBuf>,
}

/// Thread-safe tracker of active worktree leases (e.g., PTY or build sessions)
/// and in-progress removals.
///
/// Cleanup calls [`Self::try_begin_removal`] atomically before touching git or
/// the filesystem, preventing concurrent sessions from racing with deletion.
#[derive(Debug, Clone, Default)]
pub struct ActiveWorktreeLeases {
    state: Arc<Mutex<LeaseState>>,
}

impl ActiveWorktreeLeases {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires a lease keyed by both `worktree_id` and `path`.
    pub fn acquire(&self, worktree_id: &str, path: &Path) -> Result<WorktreeLease, WorktreeError> {
        let norm_path = normalize_lease_path(path);
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.removing_ids.contains(worktree_id)
            || guard
                .removing_paths
                .iter()
                .any(|p| paths_overlap(p, &norm_path))
        {
            return Err(WorktreeError::WorktreeRemoving {
                worktree_id: worktree_id.to_owned(),
            });
        }
        *guard.by_id.entry(worktree_id.to_owned()).or_insert(0) += 1;
        *guard.by_path.entry(norm_path.clone()).or_insert(0) += 1;
        Ok(WorktreeLease {
            state: Arc::clone(&self.state),
            worktree_id: Some(worktree_id.to_owned()),
            path: Some(norm_path),
        })
    }

    /// Acquires a lease keyed only by `worktree_id`.
    pub fn acquire_id(&self, worktree_id: &str) -> Result<WorktreeLease, WorktreeError> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.removing_ids.contains(worktree_id) {
            return Err(WorktreeError::WorktreeRemoving {
                worktree_id: worktree_id.to_owned(),
            });
        }
        *guard.by_id.entry(worktree_id.to_owned()).or_insert(0) += 1;
        Ok(WorktreeLease {
            state: Arc::clone(&self.state),
            worktree_id: Some(worktree_id.to_owned()),
            path: None,
        })
    }

    /// Acquires a lease keyed only by filesystem `path`.
    pub fn acquire_path(&self, path: &Path) -> Result<WorktreeLease, WorktreeError> {
        let norm_path = normalize_lease_path(path);
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard
            .removing_paths
            .iter()
            .any(|p| paths_overlap(p, &norm_path))
        {
            return Err(WorktreeError::WorktreeRemoving {
                worktree_id: norm_path.display().to_string(),
            });
        }
        *guard.by_path.entry(norm_path.clone()).or_insert(0) += 1;
        Ok(WorktreeLease {
            state: Arc::clone(&self.state),
            worktree_id: None,
            path: Some(norm_path),
        })
    }

    /// Returns the active lease count observed for `worktree_id` and any path
    /// overlapping `path` (equal to, ancestor of, or descendant of `path`).
    ///
    /// Takes the max of the ID count and overlapping path sum so a single
    /// dual-keyed lease acquired via [`Self::acquire`] is counted once, while
    /// distinct leased descendants under an ancestor path are summed.
    pub fn lease_count(&self, worktree_id: &str, path: &Path) -> usize {
        let norm_path = normalize_lease_path(path);
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let id_count = guard.by_id.get(worktree_id).copied().unwrap_or(0);
        let path_count: usize = guard
            .by_path
            .iter()
            .filter(|(p, _)| paths_overlap(p, &norm_path))
            .map(|(_, c)| *c)
            .sum();
        id_count.max(path_count)
    }

    /// Returns `true` if either `worktree_id` or any path overlapping `path`
    /// currently has an active lease.
    pub fn is_busy(&self, worktree_id: &str, path: &Path) -> bool {
        self.lease_count(worktree_id, path) > 0
    }

    /// Atomically reserves exclusive access for `(worktree_id, path)`.
    ///
    /// Alias for [`Self::try_begin_removal`] used by mutating workflows such as
    /// `author/iterate`, `b4 trailers -u`, `b4 send`, and series reorder.
    pub fn try_acquire_exclusive(
        &self,
        worktree_id: &str,
        path: &Path,
    ) -> Result<ExclusiveWorktreeGuard, WorktreeError> {
        self.try_begin_removal(worktree_id, path)
    }

    /// Atomically reserves exclusive removal/prepare access for `(worktree_id, path)`.
    ///
    /// Refuses with [`WorktreeError::WorktreeBusy`] when any active lease matches
    /// `worktree_id` or overlaps `path` (equal, ancestor, or descendant), or
    /// [`WorktreeError::WorktreeRemoving`] when an overlapping operation is in flight.
    pub fn try_begin_removal(
        &self,
        worktree_id: &str,
        path: &Path,
    ) -> Result<RemovalGuard, WorktreeError> {
        let norm_path = normalize_lease_path(path);
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let id_count = guard.by_id.get(worktree_id).copied().unwrap_or(0);
        let path_count: usize = guard
            .by_path
            .iter()
            .filter(|(p, _)| paths_overlap(p, &norm_path))
            .map(|(_, c)| *c)
            .sum();
        let active_leases = id_count.max(path_count);
        if active_leases > 0 {
            return Err(WorktreeError::WorktreeBusy {
                worktree_id: worktree_id.to_owned(),
                path: path.to_path_buf(),
                active_leases,
            });
        }
        if guard.removing_ids.contains(worktree_id)
            || guard
                .removing_paths
                .iter()
                .any(|p| paths_overlap(p, &norm_path))
        {
            return Err(WorktreeError::WorktreeRemoving {
                worktree_id: worktree_id.to_owned(),
            });
        }
        guard.removing_ids.insert(worktree_id.to_owned());
        guard.removing_paths.insert(norm_path.clone());
        Ok(RemovalGuard {
            reuse_only: false,
            state: Arc::clone(&self.state),
            worktree_id: worktree_id.to_owned(),
            path: norm_path,
        })
    }
}

/// RAII lease guard held while a session or build actively uses a worktree.
#[derive(Debug)]
pub struct WorktreeLease {
    state: Arc<Mutex<LeaseState>>,
    worktree_id: Option<String>,
    path: Option<PathBuf>,
}

impl Drop for WorktreeLease {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(id) = self.worktree_id.take() {
            if let Some(count) = guard.by_id.get_mut(&id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.by_id.remove(&id);
                }
            }
        }
        if let Some(path) = self.path.take() {
            if let Some(count) = guard.by_path.get_mut(&path) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.by_path.remove(&path);
                }
            }
        }
    }
}

/// RAII guard preventing new leases from being acquired while a worktree is
/// being removed or recreated.
#[derive(Debug)]
pub struct RemovalGuard {
    pub(crate) reuse_only: bool,
    state: Arc<Mutex<LeaseState>>,
    worktree_id: String,
    path: PathBuf,
}

/// Alias for [`RemovalGuard`] emphasizing exclusive access for mutating worktree workflows.
pub type ExclusiveWorktreeGuard = RemovalGuard;

impl RemovalGuard {
    /// A pinned checkout may be reused, but never replaced on a revision change.
    pub fn restrict_to_reuse(&mut self) {
        self.reuse_only = true;
    }

    /// Returns `true` when this guard covers the given `(worktree_id, path)`.
    pub fn matches(&self, worktree_id: &str, path: &Path) -> bool {
        self.worktree_id == worktree_id && self.path == normalize_lease_path(path)
    }

    /// Atomically rebinds the locked `worktree_id` to `new_id` while continuously
    /// holding the exclusive lock on `self.path`.
    ///
    /// Fails with [`WorktreeError::WorktreeBusy`] when `new_id` has active leases
    /// or [`WorktreeError::WorktreeRemoving`] when another exclusive guard holds `new_id`.
    pub fn try_rebind_id(&mut self, new_id: &str) -> Result<(), WorktreeError> {
        if self.worktree_id == new_id {
            return Ok(());
        }
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let active_leases = guard.by_id.get(new_id).copied().unwrap_or(0);
        if active_leases > 0 {
            return Err(WorktreeError::WorktreeBusy {
                worktree_id: new_id.to_owned(),
                path: self.path.clone(),
                active_leases,
            });
        }
        if guard.removing_ids.contains(new_id) {
            return Err(WorktreeError::WorktreeRemoving {
                worktree_id: new_id.to_owned(),
            });
        }
        guard.removing_ids.remove(&self.worktree_id);
        guard.removing_ids.insert(new_id.to_owned());
        self.worktree_id = new_id.to_owned();
        Ok(())
    }
}

impl Drop for RemovalGuard {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.removing_ids.remove(&self.worktree_id);
        guard.removing_paths.remove(&self.path);
    }
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Normalizes a lease path by canonicalizing its longest existing ancestor and
/// appending any non-existent trailing components so symlinked parents match
/// consistently both before and after directory creation.
pub fn normalize_lease_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut missing = Vec::new();
    let mut cursor = path;
    while let Some(name) = cursor.file_name() {
        missing.push(name.to_os_string());
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                    let mut out = canon_parent;
                    for part in missing.into_iter().rev() {
                        out.push(part);
                    }
                    return out;
                }
                cursor = parent;
            }
            _ => break,
        }
    }
    path.to_path_buf()
}
