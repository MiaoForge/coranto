//! Local, project-scoped logical usage. Never accept paths from HTTP clients.
pub(crate) mod manage;
mod outputs;
use crate::{
    error::HttpError,
    handlers::{map_db_error, require_session},
    managed_git,
    server::AppState,
};
use axum::{extract::State, http::HeaderMap, Json};
use coranto_core::inbox::ProjectStorageDto;
use coranto_db::DbError;
use coranto_worktree::{build_worktree_path, verify_leaf_worktree_path};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

struct Snapshot {
    created: Instant,
    ids: Vec<String>,
    rows: Vec<ProjectStorageDto>,
}
#[derive(Clone, Default)]
pub(crate) struct StorageCache(
    Arc<Mutex<Option<Snapshot>>>,
    pub(crate) Arc<tokio::sync::RwLock<()>>,
);
impl StorageCache {
    pub(crate) async fn invalidate(&self) {
        *self.0.lock().await = None;
    }
}

// Only charge payloads with a clear project owner. Page overhead, FTS, audit
// records and the WAL are shared. Byte length avoids treating UTF-8 as ASCII.
const METADATA: &str = r#"
SELECT repo_id, sum(bytes) FROM (
 SELECT id AS repo_id, length(CAST(slug || display_name AS BLOB)) AS bytes FROM repositories
 UNION ALL SELECT repo_id, length(CAST(scope || result AS BLOB)) FROM pr_pages
 UNION ALL SELECT repo_id, length(CAST(title || author_name || latest_revision AS BLOB)) FROM items
 UNION ALL SELECT i.repo_id, length(CAST(c.paths_json AS BLOB)) FROM pr_list_cache c JOIN items i ON i.id=c.item_id
 UNION ALL SELECT i.repo_id, length(CAST(m.subject || m.body_text || m.raw_headers_json AS BLOB)) FROM mail_messages m JOIN items i ON i.id=m.item_id
 UNION ALL SELECT i.repo_id, length(CAST(p.body_markdown AS BLOB)) FROM pr_records p JOIN items i ON i.id=p.item_id
 UNION ALL SELECT i.repo_id, length(CAST(c.body_markdown AS BLOB)) FROM pr_comments c JOIN items i ON i.id=c.item_id
 UNION ALL SELECT i.repo_id, length(CAST(d.raw_diff AS BLOB)) FROM pr_diffs d JOIN items i ON i.id=d.item_id
 UNION ALL SELECT i.repo_id, length(CAST(d.body_text || d.inline_comments_json AS BLOB)) FROM drafts d JOIN items i ON i.id=d.item_id
 UNION ALL SELECT r.repo_id, length(CAST(s.stdout_log AS BLOB))+length(CAST(s.stderr_log AS BLOB)) FROM verification_run_steps s JOIN verification_runs r ON r.id=s.run_id
) GROUP BY repo_id"#;

pub(crate) async fn get_storage(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ProjectStorageDto>>, HttpError> {
    require_session(&state, &headers)?;
    // Move the guard into the blocking task: a disconnected browser must
    // not let another request start a second walk of a large checkout.
    let mut cache = state.storage.0.clone().lock_owned().await;
    let repos = state.db.list_repositories().await.map_err(map_db_error)?;
    let ids: Vec<_> = repos.iter().map(|r| r.id.clone()).collect();
    if let Some(snapshot) = cache
        .as_ref()
        .filter(|s| s.ids == ids && s.created.elapsed() < Duration::from_secs(120))
    {
        return Ok(Json(snapshot.rows.clone()));
    }
    let sizes: HashMap<_, _> = sqlx::query_as::<_, (String, i64)>(METADATA)
        .fetch_all(state.db.pool())
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?
        .into_iter()
        .collect();
    let mut trees = HashMap::<String, Vec<String>>::new();
    for (repo, item) in sqlx::query_as::<_, (String, String)>(
        "SELECT repo_id,COALESCE(NULLIF(origin_item_id,''),item_id) FROM worktrees",
    )
    .fetch_all(state.db.pool())
    .await
    .map_err(|e| map_db_error(DbError::from(e)))?
    {
        trees.entry(repo).or_default().push(item);
    }
    let root = state.worktrees.root().to_owned();
    tokio::task::spawn_blocking(move || {
        let mut rows = Vec::new();
        let mut scan = Scan::default();
        for repo in repos {
            let mut row = ProjectStorageDto {
                repo_id: repo.id.clone(),
                metadata_bytes: sizes.get(&repo.id).copied().unwrap_or_default().max(0) as u64,
                ..Default::default()
            };
            if let Some(dir) = managed_git::cache_root(&repo) {
                if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_symlink()) {
                    row.partial = true;
                } else {
                    if let Some(git) = managed_git::managed_path(&repo) {
                        row.git_bytes = scan.bytes(&git, &mut row.partial);
                    } else {
                        row.git_bytes = scan.bytes(&dir.join("main.git"), &mut row.partial);
                    }
                    for name in ["cmake-v1", "python-cache-v1"] {
                        row.cache_bytes = row
                            .cache_bytes
                            .saturating_add(scan.bytes(&dir.join(name), &mut row.partial));
                    }
                }
            }
            if let Some(dir) = crate::workbench::clangd::index::directory(&repo.id) {
                row.index_bytes = scan.bytes(&dir, &mut row.partial);
            }
            // Derive paths from IDs like WorktreeManager. A stale database
            // path or an external repository must never select another tree.
            for item in trees.remove(&repo.id).unwrap_or_default() {
                let path = build_worktree_path(&root, &repo.slug, &item)
                    .and_then(|p| verify_leaf_worktree_path(&root, &p));
                match path {
                    Ok(p) if p.is_dir() => {
                        row.worktree_count += 1;
                        let (source, output) = scan.checkout(&p, &mut row.partial);
                        row.worktree_bytes = row.worktree_bytes.saturating_add(source);
                        row.artifact_bytes = row.artifact_bytes.saturating_add(output);
                    }
                    _ => row.partial = true,
                }
            }
            rows.push(row);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        for row in &mut rows {
            row.measured_at = now;
        }
        *cache = Some(Snapshot {
            created: Instant::now(),
            ids,
            rows: rows.clone(),
        });
        Json(rows)
    })
    .await
    .map_err(|_| HttpError::internal("storage_scan", "存储统计未完成"))
}

#[derive(Default)]
struct Scan {
    #[cfg(unix)]
    linked: HashSet<(u64, u64)>,
}
impl Scan {
    fn checkout(&mut self, root: &Path, partial: &mut bool) -> (u64, u64) {
        let output = outputs::recognized(root);
        let source = self.walk(root, partial, output.as_deref());
        let artifacts = output.map_or(0, |p| self.bytes(&p, partial));
        (source, artifacts)
    }
    fn bytes(&mut self, root: &Path, partial: &mut bool) -> u64 {
        self.walk(root, partial, None)
    }
    fn walk(&mut self, root: &Path, partial: &mut bool, exclude: Option<&Path>) -> u64 {
        let mut bytes = 0_u64;
        let mut pending = vec![root.to_owned()];
        while let Some(dir) = pending.pop() {
            match fs::symlink_metadata(&dir) {
                Ok(m) if m.is_dir() => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                _ => {
                    *partial = true;
                    continue;
                }
            }
            let Ok(entries) = fs::read_dir(dir) else {
                *partial = true;
                continue;
            };
            for entry in entries {
                let Ok((path, meta)) = entry.and_then(|e| Ok((e.path(), e.metadata()?))) else {
                    *partial = true;
                    continue;
                };
                if Some(path.as_path()) == exclude {
                    continue;
                }
                if meta.is_dir() {
                    pending.push(path);
                }
                if !meta.is_file() {
                    continue;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() > 1 && !self.linked.insert((meta.dev(), meta.ino())) {
                        continue;
                    }
                }
                bytes = bytes.saturating_add(meta.len());
            }
        }
        bytes
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn storage_skips_links_and_deduplicates_shared_objects() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let wt = temp.path().join("tree");
        fs::create_dir(&cache).unwrap();
        fs::create_dir(&wt).unwrap();
        fs::write(cache.join("obj"), b"shared").unwrap();
        fs::hard_link(cache.join("obj"), wt.join("obj")).unwrap();
        fs::write(wt.join("file"), b"abc").unwrap();
        std::os::unix::fs::symlink(temp.path(), wt.join("link")).unwrap();
        let mut scan = Scan::default();
        let mut partial = false;
        assert_eq!(scan.bytes(&cache, &mut partial), 6);
        assert_eq!(scan.bytes(&wt, &mut partial), 3);
        assert_eq!(scan.bytes(&wt.join("missing"), &mut partial), 0);
        assert!(!partial);
        assert_eq!(scan.bytes(&wt.join("link"), &mut partial), 0);
        assert!(partial);
    }
}
