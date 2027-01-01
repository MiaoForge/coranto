//! Event-driven OS filesystem watcher for active Workbench checkouts.
//!
//! Inspired by VS Code's file watcher architecture:
//! - Uses OS-native watchers (`notify::RecommendedWatcher`: inotify / FSEvents /
//!   ReadDirectoryChangesW) so idle workspaces consume zero CPU and zero HTTP polling.
//! - Skips high-churn build/dependency directories (`target`, `node_modules`, `dist`,
//!   `.git/objects`, etc.) to avoid compile storms and inotify watch exhaustion.
//! - Watches `.git` metadata (`HEAD`, `index`, `refs/**`) to react immediately to
//!   external `git add`, `git commit`, `git checkout`, and `git rebase`.
//! - Debounces and coalesces bursts into a single typed `WsServerEvent::WorkbenchChanged`
//!   broadcast, and releases OS watches as soon as the last WebSocket lease drops.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_core::{WorkbenchChangeKind, WsServerEvent};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::broadcast::EventBus;

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(250);
const MAX_WATCHED_DIRS: usize = 4096;
const MAX_REPORTED_PATHS: usize = 64;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".cache",
    "__pycache__",
    ".venv",
    ".coranto",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WatchKey {
    repo_id: String,
    checkout: PathBuf,
}

struct ActiveWatch {
    refs: usize,
    cancel: CancellationToken,
}

/// Shared, reference-counted registry of active OS filesystem watchers.
#[derive(Clone, Default)]
pub(crate) struct WorkbenchWatcher {
    inner: Arc<Mutex<HashMap<WatchKey, ActiveWatch>>>,
}

/// RAII lease returned to a WebSocket connection. Dropping the lease decrements
/// the watcher's reference count and tears down the OS watcher when unused.
pub(crate) struct WatchLease {
    registry: Arc<Mutex<HashMap<WatchKey, ActiveWatch>>>,
    key: WatchKey,
}

impl Drop for WatchLease {
    fn drop(&mut self) {
        let mut map = match self.registry.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(entry) = map.get_mut(&self.key) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                entry.cancel.cancel();
                map.remove(&self.key);
            }
        }
    }
}

impl WorkbenchWatcher {
    /// Starts (or joins an existing) OS watcher for `(repo_id, checkout)` and
    /// returns an RAII `WatchLease`.
    pub(crate) fn acquire(
        &self,
        repo_id: String,
        checkout: PathBuf,
        events: EventBus,
        shutdown: CancellationToken,
    ) -> Result<WatchLease, notify::Error> {
        let key = WatchKey {
            repo_id: repo_id.clone(),
            checkout: checkout.clone(),
        };
        let mut map = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(entry) = map.get_mut(&key) {
            entry.refs += 1;
            return Ok(WatchLease {
                registry: Arc::clone(&self.inner),
                key,
            });
        }

        let cancel = shutdown.child_token();
        spawn_checkout_watcher(repo_id, checkout, events, cancel.clone())?;
        map.insert(key.clone(), ActiveWatch { refs: 1, cancel });
        Ok(WatchLease {
            registry: Arc::clone(&self.inner),
            key,
        })
    }
}

pub(crate) fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

pub(crate) fn path_contains_ignored_dir(rel: &Path) -> bool {
    rel.components().any(|c| match c {
        Component::Normal(seg) => seg.to_str().is_some_and(is_ignored_dir_name),
        _ => false,
    })
}

/// Resolves the actual Git directory for a checkout (handling both normal
/// `.git/` directories and linked worktree `.git` files with `gitdir: ...`).
fn resolve_git_dir(checkout: &Path) -> Option<PathBuf> {
    let dot_git = checkout.join(".git");
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok().or(Some(dot_git));
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let target = raw.trim().strip_prefix("gitdir:")?.trim();
        let resolved = if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            checkout.join(target)
        };
        return resolved.canonicalize().ok().or(Some(resolved));
    }
    None
}

fn is_relevant_git_path(rel_git: &Path) -> bool {
    let Some(first) = rel_git.components().next() else {
        return false;
    };
    let Component::Normal(first_os) = first else {
        return false;
    };
    let Some(first_str) = first_os.to_str() else {
        return false;
    };
    // Ignore transient lock files (e.g. `index.lock`) and noisy object/log writes.
    if rel_git
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lock"))
    {
        return false;
    }
    matches!(
        first_str,
        "HEAD"
            | "index"
            | "packed-refs"
            | "refs"
            | "MERGE_HEAD"
            | "REBASE_HEAD"
            | "CHERRY_PICK_HEAD"
            | "ORIG_HEAD"
    )
}

#[derive(Debug, Default)]
struct ClassifiedBatch {
    kinds: BTreeSet<WorkbenchChangeKind>,
    paths: BTreeSet<String>,
    new_dirs: Vec<PathBuf>,
}

fn classify_event(
    event: &Event,
    checkout: &Path,
    git_dir: Option<&Path>,
    batch: &mut ClassifiedBatch,
) {
    if matches!(event.kind, EventKind::Access(_)) {
        return;
    }
    let is_tree_kind = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(notify::event::ModifyKind::Name(_))
    );
    let is_content_kind = matches!(
        event.kind,
        EventKind::Modify(notify::event::ModifyKind::Data(_) | notify::event::ModifyKind::Any)
            | EventKind::Any
    );

    for path in &event.paths {
        if let Some(gd) = git_dir {
            if let Ok(rel_git) = path.strip_prefix(gd) {
                if is_relevant_git_path(rel_git) {
                    batch.kinds.insert(WorkbenchChangeKind::Git);
                }
                continue;
            }
        }
        let Ok(rel) = path.strip_prefix(checkout) else {
            continue;
        };
        if rel.as_os_str().is_empty() || path_contains_ignored_dir(rel) {
            continue;
        }
        if is_tree_kind {
            batch.kinds.insert(WorkbenchChangeKind::Tree);
            if path.is_dir() {
                batch.new_dirs.push(path.clone());
            }
        } else if is_content_kind {
            batch.kinds.insert(WorkbenchChangeKind::Content);
        } else {
            continue;
        }
        if batch.paths.len() < MAX_REPORTED_PATHS {
            let rel_str = rel
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if !rel_str.is_empty() {
                batch.paths.insert(rel_str);
            }
        }
    }
}

fn watch_tree_filtered(
    watcher: &mut RecommendedWatcher,
    root: &Path,
    watched_count: &mut usize,
) -> Result<(), notify::Error> {
    let mut queue = VecDeque::new();
    queue.push_back(root.to_path_buf());
    while let Some(dir) = queue.pop_front() {
        if *watched_count >= MAX_WATCHED_DIRS {
            tracing::warn!(
                checkout = %root.display(),
                limit = MAX_WATCHED_DIRS,
                "workbench watcher reached directory watch cap; remaining subdirectories skipped"
            );
            break;
        }
        if let Err(err) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
            if dir == root {
                return Err(err);
            }
            continue;
        }
        *watched_count += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            if entry.file_name().to_str().is_some_and(is_ignored_dir_name) {
                continue;
            }
            queue.push_back(entry.path());
        }
    }
    Ok(())
}

fn spawn_checkout_watcher(
    repo_id: String,
    checkout: PathBuf,
    events: EventBus,
    cancel: CancellationToken,
) -> Result<(), notify::Error> {
    let (tx, mut rx) = mpsc::channel::<Event>(256);
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            let _ = tx.try_send(event);
        }
    })?;

    let mut watched_count = 0usize;
    watch_tree_filtered(&mut watcher, &checkout, &mut watched_count)?;

    let git_dir = resolve_git_dir(&checkout);
    if let Some(ref gd) = git_dir {
        let _ = watcher.watch(gd, RecursiveMode::NonRecursive);
        let refs_dir = gd.join("refs");
        if refs_dir.is_dir() {
            let _ = watcher.watch(&refs_dir, RecursiveMode::Recursive);
        }
    }

    let checkout_str = checkout.to_string_lossy().into_owned();
    tokio::spawn(async move {
        // Keep `watcher` alive for the lifetime of this task.
        let mut watcher = watcher;
        let mut batch = ClassifiedBatch::default();
        let debounce = tokio::time::sleep(DEBOUNCE_WINDOW);
        tokio::pin!(debounce);
        let mut pending = false;

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                maybe_event = rx.recv() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    classify_event(&event, &checkout, git_dir.as_deref(), &mut batch);
                    for dir in batch.new_dirs.drain(..) {
                        let _ = watch_tree_filtered(&mut watcher, &dir, &mut watched_count);
                    }
                    if !batch.kinds.is_empty() {
                        debounce.as_mut().reset(tokio::time::Instant::now() + DEBOUNCE_WINDOW);
                        pending = true;
                    }
                }
                _ = &mut debounce, if pending => {
                    pending = false;
                    let kinds: Vec<WorkbenchChangeKind> = batch.kinds.iter().copied().collect();
                    let paths: Vec<String> = batch.paths.iter().cloned().collect();
                    batch.kinds.clear();
                    batch.paths.clear();
                    if !kinds.is_empty() {
                        events.publish(WsServerEvent::WorkbenchChanged {
                            repo_id: repo_id.clone(),
                            checkout: checkout_str.clone(),
                            kinds,
                            paths,
                        });
                    }
                }
            }
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_noisy_build_and_git_object_paths() {
        assert!(path_contains_ignored_dir(Path::new(
            "target/debug/corantod"
        )));
        assert!(path_contains_ignored_dir(Path::new(
            "frontend/node_modules/a"
        )));
        assert!(path_contains_ignored_dir(Path::new(".git/objects/ab/cd")));
        assert!(!path_contains_ignored_dir(Path::new("src/main.rs")));

        assert!(is_relevant_git_path(Path::new("HEAD")));
        assert!(is_relevant_git_path(Path::new("index")));
        assert!(is_relevant_git_path(Path::new("refs/heads/main")));
        assert!(!is_relevant_git_path(Path::new("index.lock")));
        assert!(!is_relevant_git_path(Path::new("objects/pack/foo")));
    }

    #[tokio::test]
    async fn watcher_emits_debounced_workbench_changed_events_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonicalize");
        std::fs::create_dir_all(root.join("src")).expect("create src");
        std::fs::create_dir_all(root.join(".git/refs/heads")).expect("create .git");
        std::fs::write(root.join("src/app.rs"), "fn main() {}\n").expect("seed file");

        let bus = EventBus::new();
        let mut rx = bus.subscribe();
        let shutdown = CancellationToken::new();
        let registry = WorkbenchWatcher::default();

        let lease = registry
            .acquire("repo-1".to_owned(), root.clone(), bus, shutdown.clone())
            .expect("acquire watcher");

        // Trigger a working-tree file creation + modification.
        std::fs::write(root.join("src/new.rs"), "pub fn hi() {}\n").expect("write new file");

        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("timed out waiting for workbench_changed")
            .expect("broadcast recv");
        match ev {
            WsServerEvent::WorkbenchChanged {
                repo_id,
                checkout,
                kinds,
                paths,
            } => {
                assert_eq!(repo_id, "repo-1");
                assert_eq!(checkout, root.to_string_lossy());
                assert!(!kinds.is_empty());
                assert!(paths.iter().any(|p| p == "src/new.rs"));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Dropping the last lease removes the entry and stops the watcher cleanly.
        drop(lease);
        assert!(registry.inner.lock().unwrap().is_empty());
    }
}
