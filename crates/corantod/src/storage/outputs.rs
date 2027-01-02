//! Only an explicitly approved, unchanged build-review checkout can be pruned.
//! No filesystem path comes from the client or the CMake cache.
use super::{
    manage::{blocked, db, git, pinned, unavailable},
    *,
};
use coranto_db::{RepositoryRecord, WorktreeRecord};
use std::path::PathBuf;

pub(super) fn recognized(root: &Path) -> Option<PathBuf> {
    let dir = root.join("build-review");
    if !fs::symlink_metadata(&dir).ok()?.is_dir() {
        return None;
    }
    for name in ["CMakeCache.txt", "build.ninja"] {
        if !fs::symlink_metadata(dir.join(name)).ok()?.is_file() {
            return None;
        }
    }
    Some(dir)
}

pub(super) async fn verified_path(
    state: &AppState,
    repo: &RepositoryRecord,
    row: &WorktreeRecord,
) -> Result<PathBuf, HttpError> {
    let origin = state
        .db
        .get_worktree_origin_item_id(&row.id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| blocked("工作树不存在"))?;
    let path = state
        .review
        .worktrees
        .planned_path(&repo.slug, &origin)
        .ok()
        .and_then(|p| verify_leaf_worktree_path(state.review.worktrees.root(), &p).ok())
        .filter(|p| p == Path::new(&row.path) && p.is_dir() && repo.id == row.repo_id)
        .ok_or_else(|| blocked("工作树路径异常"))?;
    let store = managed_git::managed_path(repo).ok_or_else(|| blocked("非托管仓库"))?;
    if git(
        state,
        &path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?
        != store.to_string_lossy()
        || git(state, &path, &["rev-parse", "HEAD"]).await? != row.applied_revision
        || git(state, &path, &["rev-parse", "--abbrev-ref", "HEAD"]).await? != "HEAD"
    {
        return Err(blocked("工作树版本已变化"));
    }
    Ok(path)
}

// Include directory membership and modification times, without reading gigabytes
// of object contents. Links are recorded as links, never traversed.
fn stamp(dir: &Path, id: &str, revision: &str) -> io::Result<String> {
    use std::fmt::Write;
    let mut snapshot = format!("{id}/{revision}");
    let mut pending = vec![dir.to_owned()];
    while let Some(path) = pending.pop() {
        let m = fs::symlink_metadata(&path)?;
        if m.is_dir() {
            let mut children = fs::read_dir(&path)?
                .map(|e| e.map(|x| x.path()))
                .collect::<io::Result<Vec<_>>>()?;
            children.sort();
            for p in children {
                if p.ends_with(".git") {
                    return Err(io::Error::other("nested checkout"));
                }
                pending.push(p);
            }
        } else if !m.is_file() && !m.is_symlink() {
            return Err(io::Error::other("unexpected entry"));
        }
        let _ = writeln!(
            snapshot,
            "{:?}:{:?}:{}:{:?}",
            path.strip_prefix(dir).map_err(io::Error::other)?,
            m.file_type(),
            m.len(),
            m.modified()?
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = writeln!(snapshot, "{}:{}:{}", m.ino(), m.ctime(), m.ctime_nsec());
        }
    }
    Ok(coranto_db::sha256_hex(&snapshot))
}

pub(super) async fn snapshot(
    state: &AppState,
    repo: &RepositoryRecord,
    row: &WorktreeRecord,
) -> Result<String, HttpError> {
    let root = verified_path(state, repo, row).await?;
    let dir = recognized(&root).ok_or_else(|| blocked("未识别构建目录"))?;
    let built:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM verification_runs r JOIN verification_run_steps s ON r.id=s.run_id WHERE r.worktree_id=? AND r.repo_id=? AND r.git_head_sha=? AND s.status='passed' AND s.program IN ('cmake','/usr/bin/cmake') AND EXISTS(SELECT 1 FROM json_each(s.args_json) a WHERE a.value='-B' AND json_extract(s.args_json,'$['||(a.key+1)||']')='build-review'))")
 .bind(&row.id).bind(&repo.id).bind(&row.applied_revision).fetch_one(state.db.pool()).await.map_err(db)?;
    if !built
        || !git(state, &root, &["ls-files", "--", "build-review"])
            .await?
            .is_empty()
        || git(state, &root, &["check-ignore", "--", "build-review/"])
            .await?
            .is_empty()
    {
        return Err(blocked("无法确认是 Coranto 生成的未跟踪构建目录"));
    }
    let (id, revision) = (row.id.clone(), row.applied_revision.clone());
    tokio::task::spawn_blocking(move || stamp(&dir, &id, &revision))
        .await
        .map_err(unavailable)?
        .map_err(unavailable)
}
pub(super) async fn limit(state: &AppState, id: &str) -> Result<u32, HttpError> {
    Ok(
        sqlx::query_scalar("SELECT limit_mb FROM storage_output_limits WHERE repo_id=?")
            .bind(id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(db)?
            .unwrap_or_default(),
    )
}
pub(super) async fn remove(
    state: &AppState,
    repo: &RepositoryRecord,
    id: &str,
    expected: &str,
    automatic: Option<u32>,
) -> Result<(), HttpError> {
    let row = state
        .db
        .get_worktree(id)
        .await
        .map_err(map_db_error)?
        .filter(|r| r.repo_id == repo.id)
        .ok_or_else(|| blocked("工作树不存在"))?;
    let guard = state
        .review
        .worktrees
        .try_begin_exclusive(id, Path::new(&row.path))
        .map_err(|_| blocked("工作树正在使用"))?;
    if pinned(state, id).await?
        || expected.is_empty()
        || snapshot(state, repo, &row).await? != expected
    {
        return Err(blocked("构建目录已变化或工作树已固定，请刷新"));
    }
    if let Some(mb) = automatic {
        let approved:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM storage_output_approvals WHERE worktree_id=? AND snapshot=?)").bind(id).bind(expected).fetch_one(state.db.pool()).await.map_err(db)?;
        if !approved || mb == 0 || limit(state, &repo.id).await? != mb {
            return Err(blocked("回收策略已变化"));
        }
    }
    let dir = Path::new(&row.path).join("build-review");
    // Move out of the checkout before recursive removal. Keep the exclusive
    // lease even when the requesting browser closes.
    let root = state.review.worktrees.root().to_owned();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let trash = tempfile::tempdir_in(root)?;
        fs::rename(&dir, trash.path().join("output"))?;
        trash.close()
    })
    .await
    .map_err(unavailable)?
    .map_err(unavailable)?;
    state.services.storage.invalidate().await;
    Ok(())
}

pub(super) async fn enforce(
    state: &AppState,
    repo: &RepositoryRecord,
    policy: Option<(u32, Vec<String>)>,
) -> Result<(), HttpError> {
    let mb = match &policy {
        Some((n, _)) => *n,
        None => limit(state, &repo.id).await?,
    };
    if mb > 1_000_000 || managed_git::managed_path(repo).is_none() {
        return Err(blocked("构建产物上限无效"));
    }
    let mut candidates = vec![];
    if mb > 0 {
        for row in state
            .db
            .list_worktrees()
            .await
            .map_err(map_db_error)?
            .into_iter()
            .filter(|r| r.repo_id == repo.id)
        {
            if state
                .review
                .worktrees
                .leases()
                .lease_count(&row.id, Path::new(&row.path))
                > 0
                || pinned(state, &row.id).await?
            {
                continue;
            }
            let Ok(hash) = snapshot(state, repo, &row).await else {
                continue;
            };
            let dir = Path::new(&row.path).join("build-review");
            let bytes =
                tokio::task::spawn_blocking(move || Scan::default().bytes(&dir, &mut false))
                    .await
                    .map_err(unavailable)?;
            candidates.push((row.last_used_at, row.id, hash, bytes));
        }
    }
    // New outputs can push the repository over budget, but only the
    // explicitly approved generations may be selected for removal.
    let mut total: u64 = candidates.iter().map(|e| e.3).sum();
    if let Some((_, mut expected)) = policy {
        let mut actual: Vec<_> = candidates
            .iter()
            .map(|(_, _, hash, _)| hash.clone())
            .collect();
        actual.sort();
        expected.sort();
        if actual != expected {
            return Err(blocked("构建产物已变化，请刷新后确认"));
        }
        let mut tx = state.db.begin_immediate().await.map_err(map_db_error)?;
        sqlx::query("INSERT INTO storage_output_limits(repo_id,limit_mb) VALUES(?,?) ON CONFLICT(repo_id) DO UPDATE SET limit_mb=excluded.limit_mb").bind(&repo.id).bind(mb).execute(&mut *tx).await.map_err(db)?;
        sqlx::query("DELETE FROM storage_output_approvals WHERE worktree_id IN (SELECT id FROM worktrees WHERE repo_id=?)").bind(&repo.id).execute(&mut *tx).await.map_err(db)?;
        for (_, id, hash, _) in &candidates {
            sqlx::query("INSERT INTO storage_output_approvals VALUES(?,?)")
                .bind(id)
                .bind(hash)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
    } else {
        let approved:Vec<String>=sqlx::query_scalar("SELECT snapshot FROM storage_output_approvals JOIN worktrees ON id=worktree_id WHERE repo_id=?").bind(&repo.id).fetch_all(state.db.pool()).await.map_err(db)?;
        candidates.retain(|(_, _, hash, _)| approved.contains(hash));
    }
    candidates.sort();

    for (_, id, hash, bytes) in candidates {
        if total <= u64::from(mb) * 1_000_000 {
            break;
        }
        remove(state, repo, &id, &hash, Some(mb)).await?;
        total -= bytes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn storage_outputs_split_logical_size_and_reject_changed_contents() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let dir = root.join("build-review");
        fs::create_dir(&dir).unwrap();
        fs::write(root.join("source"), "abc").unwrap();
        fs::write(dir.join("build.ninja"), "def").unwrap();
        let mut partial = false;
        assert_eq!(Scan::default().checkout(root, &mut partial), (6, 0));
        fs::write(dir.join("CMakeCache.txt"), "cache").unwrap();
        assert_eq!(Scan::default().checkout(root, &mut partial), (3, 8));
        assert!(!partial);
        let initial = stamp(&dir, "tree", "revision").unwrap();
        assert_ne!(initial, stamp(&dir, "other", "revision").unwrap());
        fs::write(dir.join("new"), "user notes").unwrap();
        assert_ne!(initial, stamp(&dir, "tree", "revision").unwrap());
        fs::create_dir(dir.join(".git")).unwrap();
        assert!(stamp(&dir, "tree", "revision").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn storage_outputs_never_follow_directory_links() {
        let d = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("build.ninja"), "def").unwrap();
        fs::write(other.path().join("CMakeCache.txt"), "cache").unwrap();
        std::os::unix::fs::symlink(other.path(), d.path().join("build-review")).unwrap();
        assert!(recognized(d.path()).is_none());
    }
}
