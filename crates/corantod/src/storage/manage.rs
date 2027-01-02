//! Only published cache entries participate in the budget. Never walk a client path.
use super::*;
use crate::handlers_agent::review::cmake;
use axum::extract::Path as Route;
use coranto_cli::CliSpec;
use coranto_core::inbox::CompilationStatsDto;
use coranto_core::inbox::{StorageAction, StorageDetailsDto, StorageEntryDto, StorageTreeDto};
use coranto_db::{RepositoryRecord, WorktreeRecord};
use std::path::PathBuf;

pub(super) fn db(e: sqlx::Error) -> HttpError {
    map_db_error(DbError::from(e))
}
pub(super) fn blocked(message: &str) -> HttpError {
    HttpError::conflict("storage_protected", message)
}
pub(super) fn unavailable(_: impl std::fmt::Display) -> HttpError {
    HttpError::internal("storage_error", "无法读取或回收缓存，请检查目录权限")
}
async fn repository(state: &AppState, id: &str) -> Result<RepositoryRecord, HttpError> {
    state
        .db
        .get_repository(id)
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| HttpError::not_found("unknown_repo", "仓库不存在"))
}

struct Entry {
    info: StorageEntryDto,
    path: PathBuf,
}
fn inventory(root: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (kind, relative) in [("cmake", "cmake-v1"), ("python", "python-cache-v1/objects")] {
        let dir = root.join(relative);
        for parent in dir
            .ancestors()
            .take_while(|p| *p != root.parent().unwrap_or(root))
        {
            match fs::symlink_metadata(parent) {
                Ok(m) if m.is_dir() => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(io::Error::other("unsafe cache directory")),
            }
        }
        let children = match fs::read_dir(dir) {
            Ok(it) => it,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for child in children {
            let child = child?;
            let name = child.file_name();
            let Some(name) = name.to_str().filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            }) else {
                continue;
            };
            let path = child.path();
            let meta = child.metadata()?;
            let mut partial = false;
            let bytes = match kind {
                "cmake" if meta.is_dir() => Scan::default().bytes(&path, &mut partial),
                "python" if meta.is_file() => meta.len(),
                _ => continue,
            };
            if partial {
                return Err(io::Error::other("incomplete scan"));
            }
            let modified_at = meta
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            entries.push(Entry {
                info: StorageEntryDto {
                    key: format!("{kind}/{name}"),
                    bytes,
                    modified_at,
                },
                path,
            });
        }
    }
    entries
        .sort_by(|a, b| (a.info.modified_at, &a.info.key).cmp(&(b.info.modified_at, &b.info.key)));
    Ok(entries)
}
enum Cleanup {
    Budget(u32),
    Single(String),
}
fn prune(root: &Path, action: Cleanup) -> io::Result<()> {
    let entries = inventory(root)?;
    let mut total: u64 = entries.iter().map(|e| e.info.bytes).sum();
    for e in entries {
        match &action {
            Cleanup::Budget(mb) if *mb == 0 || total <= u64::from(*mb) * 1_000_000 => break,
            Cleanup::Single(key) if *key != e.info.key => continue,
            _ => (),
        }
        // Unpublish atomically. A failed recursive removal must not leave a partial seed.
        let trash = tempfile::tempdir_in(
            e.path
                .parent()
                .ok_or_else(|| io::Error::other("cache path"))?,
        )?;
        fs::rename(&e.path, trash.path().join("entry"))?;
        trash.close()?;
        total -= e.info.bytes;
        if matches!(action, Cleanup::Single(_)) {
            return Ok(());
        }
    }
    if matches!(action, Cleanup::Single(_)) {
        return Err(io::Error::other("entry disappeared"));
    }
    Ok(())
}

async fn clean(
    state: &AppState,
    repo: &RepositoryRecord,
    action: Cleanup,
    save: bool,
) -> Result<(), HttpError> {
    let root = managed_git::cache_root(repo).ok_or_else(|| blocked("仅支持托管仓库"))?;
    let guard = state
        .services
        .storage
        .1
        .clone()
        .try_write_owned()
        .map_err(|_| blocked("缓存使用中，请稍后重试"))?;
    if let Cleanup::Budget(mb) = action {
        if save {
            sqlx::query("INSERT INTO storage_limits(repo_id,limit_mb) VALUES(?,?) ON CONFLICT(repo_id) DO UPDATE SET limit_mb=excluded.limit_mb").bind(&repo.id).bind(mb).execute(state.db.pool()).await.map_err(db)?;
        } else if limit(state, &repo.id).await? != mb {
            return Ok(());
        }
        if mb == 0 {
            return Ok(());
        }
    }
    let result = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        prune(&root, action)
    })
    .await
    .map_err(unavailable)?;
    state.services.storage.invalidate().await;
    result.map_err(unavailable)
}
async fn limit(state: &AppState, id: &str) -> Result<u32, HttpError> {
    Ok(
        sqlx::query_scalar("SELECT limit_mb FROM storage_limits WHERE repo_id=?")
            .bind(id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(db)?
            .unwrap_or_default(),
    )
}
/// Merged or closed GitHub PR diff caches expire after 7 days; open PRs remain
/// cached long-term and stay fresh via background auto-refresh.
pub(crate) const CLOSED_PR_CACHE_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// Expires the recoverable current-head PR diff cache for GitHub PRs that have
/// been `merged` or `closed` for at least `CLOSED_PR_CACHE_TTL_SECS`, resetting
/// `pr_list_cache.detail_pending` to `1` so reopening them fetches the current
/// head on demand. Historical revision diffs (`head_sha <> latest_revision`),
/// item summaries, read state, drafts, and audit logs are always preserved.
pub(crate) async fn expire_closed_pr_caches(
    pool: &sqlx::SqlitePool,
    now: i64,
) -> Result<u64, sqlx::Error> {
    let cutoff = now.saturating_sub(CLOSED_PR_CACHE_TTL_SECS);
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let expired: Vec<(String, String)> = sqlx::query_as(
        "SELECT i.id, i.latest_revision
         FROM items i
         INNER JOIN pr_list_cache lc ON lc.item_id = i.id
         WHERE i.protocol = 'github_pr'
           AND i.status IN ('merged', 'closed')
           AND i.updated_at <= ?1
           AND (
             lc.detail_pending = 0
             OR EXISTS (
               SELECT 1 FROM pr_diffs d
               WHERE d.item_id = i.id AND d.head_sha = i.latest_revision
             )
           )",
    )
    .bind(cutoff)
    .fetch_all(&mut *tx)
    .await?;

    if expired.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }

    for (id, head_sha) in &expired {
        sqlx::query("DELETE FROM pr_diffs WHERE item_id = ?1 AND head_sha = ?2")
            .bind(id)
            .bind(head_sha)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE pr_list_cache SET detail_pending = 1 WHERE item_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(expired.len() as u64)
}

pub(crate) async fn worker(state: AppState) {
    let mut timer = tokio::time::interval(Duration::from_secs(300));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {_=state.shutdown.cancelled()=>return,_=timer.tick()=>{}}
        let now = crate::session::unix_secs_now() as i64;
        if let Err(err) = expire_closed_pr_caches(state.db.pool(), now).await {
            tracing::debug!(error = %err, "closed PR cache expiration deferred");
        }
        if let Ok(ids) = sqlx::query_scalar::<_, String>(
            "SELECT repo_id FROM storage_output_limits WHERE limit_mb>0",
        )
        .fetch_all(state.db.pool())
        .await
        {
            for id in ids {
                let Ok(_permit) = state.runtime.updates.admit() else {
                    break;
                };
                if state.shutdown.is_cancelled() {
                    return;
                }
                if let Ok(repo) = repository(&state, &id).await {
                    if outputs::enforce(&state, &repo, None).await.is_err() {
                        tracing::debug!("output cleanup deferred for {id}");
                    }
                }
            }
        }
        let Ok(rows) = sqlx::query_as::<_, (String, u32)>(
            "SELECT repo_id,limit_mb FROM storage_limits WHERE limit_mb>0",
        )
        .fetch_all(state.db.pool())
        .await
        else {
            continue;
        };
        for (id, mb) in rows {
            let Ok(_permit) = state.runtime.updates.admit() else {
                break;
            };
            if state.shutdown.is_cancelled() {
                return;
            }
            if let Ok(repo) = repository(&state, &id).await {
                if clean(&state, &repo, Cleanup::Budget(mb), false)
                    .await
                    .is_err()
                {
                    tracing::debug!("cache cleanup deferred for {id}");
                }
            }
        }
    }
}
pub(crate) async fn pinned(state: &AppState, id: &str) -> Result<bool, HttpError> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM storage_pins WHERE worktree_id=?)")
        .bind(id)
        .fetch_one(state.db.pool())
        .await
        .map_err(db)
}
pub(super) async fn git(state: &AppState, path: &Path, args: &[&str]) -> Result<String, HttpError> {
    let spec = CliSpec::new(&state.runtime.git_bin)
        .cwd(path)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "protocol.allow=never",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(args.iter().copied())
        .timeout(state.runtime.cli_timeout);
    let out = state
        .runtime
        .cli_runner
        .run_with_cancel(&spec, state.shutdown.child_token())
        .await
        .map_err(|_| blocked("Git 无法确认工作树状态"))?;
    if !out.success() {
        return Err(blocked("Git 操作失败"));
    }
    Ok(out.stdout_lossy().trim().to_owned())
}
async fn protection(
    state: &AppState,
    repo: &RepositoryRecord,
    row: &WorktreeRecord,
) -> Result<&'static str, HttpError> {
    let Some(store) = managed_git::managed_path(repo) else {
        return Ok("非托管仓库");
    };
    let path = Path::new(&row.path);
    if git(
        state,
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?
        != store.to_string_lossy()
        || git(state, path, &["rev-parse", "--abbrev-ref", "HEAD"]).await? != "HEAD"
        || git(state, path, &["rev-parse", "HEAD"]).await? != row.applied_revision
    {
        return Ok("仓库、分支或提交已变化");
    }
    if !git(
        state,
        path,
        &[
            "status",
            "--porcelain=v1",
            "--ignored",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )
    .await?
    .is_empty()
    {
        return Ok("含本地修改、未跟踪或忽略文件");
    }
    Ok("")
}
pub(crate) async fn remove(
    state: &AppState,
    repo: &RepositoryRecord,
    row: &WorktreeRecord,
) -> Result<(), HttpError> {
    let reason = protection(state, repo, row).await?;
    if !reason.is_empty() {
        return Err(blocked(reason));
    }
    let store = managed_git::managed_path(repo).ok_or_else(|| blocked("非托管仓库"))?;
    git(state, &store, &["worktree", "remove", "--", &row.path]).await?;
    Ok(())
}

pub(crate) async fn details(
    State(state): State<AppState>,
    Route(id): Route<String>,
) -> Result<Json<StorageDetailsDto>, HttpError> {
    let repo = repository(&state, &id).await?;
    let root = managed_git::cache_root(&repo);
    let managed = managed_git::managed_path(&repo).is_some();
    let mut trees = vec![];
    for row in state
        .db
        .list_worktrees()
        .await
        .map_err(map_db_error)?
        .into_iter()
        .filter(|w| w.repo_id == id)
    {
        let origin = state
            .db
            .get_worktree_origin_item_id(&row.id)
            .await
            .map_err(map_db_error)?
            .unwrap_or_else(|| row.item_id.clone());
        let path = state
            .review
            .worktrees
            .planned_path(&repo.slug, &origin)
            .ok()
            .and_then(|p| verify_leaf_worktree_path(state.review.worktrees.root(), &p).ok())
            .filter(|p| p == Path::new(&row.path) && p.is_dir());
        let mut bytes = 0;
        let mut artifact_bytes = 0;
        let mut active = false;
        let protection = if let Some(path) = path {
            active = state.review.worktrees.leases().lease_count(&row.id, &path) > 0;
            let (size, partial) = tokio::task::spawn_blocking(move || {
                let mut partial = false;
                (Scan::default().checkout(&path, &mut partial), partial)
            })
            .await
            .map_err(unavailable)?;
            (bytes, artifact_bytes) = size;
            if active {
                "正在使用"
            } else if partial {
                "无法完整统计"
            } else {
                protection(&state, &repo, &row)
                    .await
                    .unwrap_or("Git 状态未知")
            }
        } else {
            "路径异常"
        };
        let mut title = state
            .db
            .get_item(&row.item_id)
            .await
            .map_err(map_db_error)?
            .map(|i| i.title)
            .unwrap_or_else(|| row.item_id.clone());
        if let Some(pr) = state
            .db
            .get_pr_record(&row.item_id)
            .await
            .map_err(map_db_error)?
        {
            title = format!("#{} · {title}", pr.pr_number)
        }
        let artifact_snapshot = if artifact_bytes > 0 && !active {
            outputs::snapshot(&state, &repo, &row)
                .await
                .unwrap_or_default()
        } else {
            String::new()
        };
        let approved=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM storage_output_approvals WHERE worktree_id=? AND snapshot=?)").bind(&row.id).bind(&artifact_snapshot).fetch_one(state.db.pool()).await.map_err(db)?;
        trees.push(StorageTreeDto {
            artifact_bytes,
            artifact_snapshot,
            active,
            approved,
            pinned: pinned(&state, &row.id).await?,
            id: row.id,
            title,
            bytes,
            last_used_at: row.last_used_at,
            revision: row.applied_revision,
            protection: protection.into(),
        });
    }
    let caches = if let Some(root) = root {
        let guard = state.services.storage.1.clone().read_owned().await;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            inventory(&root)
        })
        .await
        .map_err(unavailable)?
        .map_err(unavailable)?
        .into_iter()
        .map(|e| e.info)
        .collect()
    } else {
        vec![]
    };
    let mut compilations = vec![];
    let mut seen = HashSet::new();
    for (name,log,measured_at) in sqlx::query_as::<_,(String,String,i64)>("SELECT s.name,s.stdout_log,s.completed_at FROM verification_run_steps s JOIN verification_runs r ON r.id=s.run_id WHERE r.repo_id=? AND s.program='/usr/bin/ccache' AND s.args_json='[\"--print-log-stats\"]' AND s.status='passed' AND s.completed_at IS NOT NULL ORDER BY s.completed_at DESC LIMIT 24").bind(&id).fetch_all(state.db.pool()).await.map_err(db)?{
        let Some(label)=name.strip_suffix(" · 统计缓存") else{continue};
        let Some((hits,misses,reads))=cmake::counts(&log) else{continue};
        if let Some(group)=["基线 ","PR HEAD ","合并树 "].into_iter().find(|k|label.starts_with(k)){
          if seen.insert(group){compilations.push(CompilationStatsDto{label:label.into(),hits,misses,reads,measured_at});}
        }
    }
    Ok(Json(StorageDetailsDto {
        compilations,
        artifact_limit_mb: outputs::limit(&state, &id).await?,
        limit_mb: limit(&state, &id).await?,
        managed,
        busy: state.services.storage.1.try_write().is_err(),
        trees,
        caches,
    }))
}

pub(crate) async fn change(
    State(state): State<AppState>,
    Route(id): Route<String>,
    Json(action): Json<StorageAction>,
) -> Result<Json<Vec<CompilationStatsDto>>, HttpError> {
    let repo = repository(&state, &id).await?;
    match action {
        StorageAction::Artifacts {
            limit_mb,
            snapshots,
        } => outputs::enforce(&state, &repo, Some((limit_mb, snapshots))).await?,
        StorageAction::CleanOutput { id, snapshot } => {
            outputs::remove(&state, &repo, &id, &snapshot, None).await?
        }
        StorageAction::Probe { id, key } => return probe(&state, &repo, &id, &key).await.map(Json),
        StorageAction::Limit { limit_mb } if limit_mb <= 1_000_000 => {
            clean(&state, &repo, Cleanup::Budget(limit_mb), true).await?
        }
        StorageAction::Limit { .. } => return Err(HttpError::bad_request("limit", "无效容量")),
        StorageAction::Evict { key } => clean(&state, &repo, Cleanup::Single(key), false).await?,
        StorageAction::Pin { id: tree, pinned } => {
            let row = state
                .db
                .get_worktree(&tree)
                .await
                .map_err(map_db_error)?
                .filter(|w| w.repo_id == id)
                .ok_or_else(|| blocked("工作树不存在"))?;
            let _guard = state
                .review
                .worktrees
                .try_begin_exclusive(&tree, Path::new(&row.path))
                .map_err(|_| blocked("工作树使用中"))?;
            sqlx::query(if pinned {
                "INSERT OR IGNORE INTO storage_pins(worktree_id) VALUES(?)"
            } else {
                "DELETE FROM storage_pins WHERE worktree_id=?"
            })
            .bind(tree)
            .execute(state.db.pool())
            .await
            .map_err(db)?;
        }
    }
    Ok(Json(vec![]))
}

// Use the same read-only baseline, compiler launchers and stable paths as a
// review. The second run keeps only the private local cache. Never publish
// objects from a PR or turn this diagnostic into a verification attestation.
async fn probe(
    state: &AppState,
    repo: &RepositoryRecord,
    id: &str,
    key: &str,
) -> Result<Vec<CompilationStatsDto>, HttpError> {
    let Some(preset) = crate::handlers_agent::review::presets::for_repo_slug(&repo.slug)
        .filter(|p| p.supports_prewarm)
    else {
        return Err(blocked("仅支持预设 CMake 基线"));
    };
    if !key.starts_with("cmake/") {
        return Err(blocked("仅支持预设 CMake 基线"));
    }
    let row = state
        .db
        .get_worktree(id)
        .await
        .map_err(map_db_error)?
        .filter(|r| r.repo_id == repo.id)
        .ok_or_else(|| blocked("工作树不存在"))?;
    let _lease = state
        .review
        .worktrees
        .leases()
        .acquire(id, Path::new(&row.path))
        .map_err(|_| blocked("工作树不可用"))?;
    let root = outputs::verified_path(state, repo, &row).await?;
    let _cache = state.services.storage.1.read().await;
    let parent = managed_git::managed_path(repo)
        .and_then(|p| p.parent().map(Path::to_owned))
        .ok_or_else(|| blocked("非托管仓库"))?;
    let entries = tokio::task::spawn_blocking(move || inventory(&parent))
        .await
        .map_err(unavailable)?
        .map_err(unavailable)?;
    let seed = entries
        .into_iter()
        .find(|e| e.info.key == key)
        .ok_or_else(|| blocked("缓存已变化"))?
        .path;
    let temp = tempfile::tempdir().map_err(unavailable)?;
    let run = |seed: &Path, program: String, args: Vec<String>| {
        let (root, seed, out) = (root.clone(), seed.to_owned(), temp.path().to_owned());
        async move {
            let mut spec = CliSpec::new(program.clone())
                .env_clear()
                .args(args)
                .cwd(&root)
                .timeout(Duration::from_secs(180));
            for (k, v) in cmake::environment(std::slice::from_ref(&seed)) {
                spec = spec.env(k, v)
            }
            let sandbox = coranto_sandbox::SandboxSpec::new(
                state.runtime.sandbox_config.clone(),
                state.review.worktrees.root(),
                &root,
            )
            .isolated_build_layout()
            .temp_dir(out)
            .ro_bind(&seed)
            .wrap_cli_spec(&spec)
            .map_err(|_| blocked("无法建立隔离构建环境"))?;
            let result = state
                .runtime
                .cli_runner
                .run_checked_with_cancel(&sandbox.cli_spec, state.shutdown.child_token())
                .await
                .map_err(|_| blocked(&format!("缓存验证失败 · {program}")))?;
            Ok::<_, HttpError>(result.stdout_lossy().to_string())
        }
    };
    run(&seed, cmake::tool("cmake"), cmake::configure(Some(preset))).await?;
    let mut rows = vec![];
    let next = tempfile::tempdir().map_err(unavailable)?;
    let mut phases = vec!["共享基线试编", "本地热缓存复编"];
    if cmake::supports_local_layout(state, &state.shutdown).await {
        phases.push("跨代只读复编")
    }
    let mut seed = seed;
    for (i, label) in phases.into_iter().enumerate() {
        if i == 2 {
            // Recreate the next-generation layout in a disposable location only.
            seed = next.path().join("seed");
            fs::rename(temp.path().join("local"), &seed).map_err(unavailable)?;
            cmake::mark_local(&seed).map_err(unavailable)?;
        }
        if i > 0 {
            run(
                &seed,
                cmake::tool("ninja"),
                [
                    "-C",
                    "/tmp/coranto-out/build",
                    "-t",
                    "clean",
                    "LLVMDemangle",
                ]
                .map(String::from)
                .to_vec(),
            )
            .await?;
        }
        let log = temp.path().join("stats.log");
        if let Err(e) = fs::remove_file(log) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(unavailable(e));
            }
        }
        run(
            &seed,
            cmake::tool("ninja"),
            ["-C", "/tmp/coranto-out/build", "-j2", "LLVMDemangle"]
                .map(String::from)
                .to_vec(),
        )
        .await?;
        let log = run(
            &seed,
            cmake::tool("ccache"),
            vec!["--print-log-stats".into()],
        )
        .await?;
        let (hits, misses, reads) = cmake::counts(&log).ok_or_else(|| blocked("编译统计不可用"))?;
        rows.push(CompilationStatsDto {
            label: label.into(),
            hits,
            misses,
            reads,
            measured_at: crate::session::unix_secs_now() as i64,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn storage_budget_preserves_scratch_and_newer_entries() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("cmake-v1");
        let hash = "a".repeat(64);
        let seed = dir.join(&hash);
        fs::create_dir_all(&seed).unwrap();
        fs::File::create(seed.join("obj"))
            .unwrap()
            .set_len(900_000)
            .unwrap();
        fs::File::open(&seed)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        let scratch = dir.join("build-temp");
        fs::create_dir(&scratch).unwrap();
        let obj = temp.path().join("python-cache-v1/objects").join(&hash);
        fs::create_dir_all(obj.parent().unwrap()).unwrap();
        fs::File::create(&obj).unwrap().set_len(800_000).unwrap();
        prune(temp.path(), Cleanup::Budget(0)).unwrap();
        assert!(seed.exists());
        prune(temp.path(), Cleanup::Budget(1)).unwrap();
        assert!(!seed.exists() && scratch.exists() && obj.exists());
        assert!(prune(temp.path(), Cleanup::Single("../build-temp".into())).is_err());
        prune(temp.path(), Cleanup::Single(format!("python/{hash}"))).unwrap();
        assert!(scratch.exists() && !obj.exists());
    }
    #[cfg(unix)]
    #[test]
    fn storage_rejects_linked_cache_parent() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), root.path().join("cmake-v1")).unwrap();
        assert!(inventory(root.path()).is_err());
    }

    #[tokio::test]
    async fn expires_merged_and_closed_pr_caches_after_seven_days_while_retaining_open_and_recent()
    {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db = coranto_db::Database::open(&tmp.path().join("expire.db"))
            .await
            .expect("open db");
        let pool = db.pool();
        let now: i64 = 2_000_000_000;
        let old = now - CLOSED_PR_CACHE_TTL_SECS - 60;
        let recent = now - 3 * 24 * 60 * 60;

        sqlx::query(
            "INSERT INTO repositories(id, slug, display_name, protocol, created_at, updated_at)
             VALUES('r1', 'org/repo', 'repo', 'github_pr', 1, 1)",
        )
        .execute(pool)
        .await
        .unwrap();

        let seed = |id: &'static str, status: &'static str, updated_at: i64| async move {
            sqlx::query(
                "INSERT INTO items(id, repo_id, protocol, external_id, role, title, author_name, latest_revision, status, triage_state, created_at, updated_at)
                 VALUES(?, 'r1', 'github_pr', ?, 'authored', ?, 'alice', 'sha1', ?, 'inbox', 1, ?)",
            )
            .bind(id)
            .bind(id)
            .bind(id)
            .bind(status)
            .bind(updated_at)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO pr_list_cache(item_id, fingerprint, paths_json, checks_state, comment_count, detail_pending)
                 VALUES(?, 'fp', '[]', 'none', 0, 0)",
            )
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO pr_diffs(item_id, head_sha, base_sha, base_ref, raw_diff, updated_at)
                 VALUES(?, 'sha1', 'base', 'main', 'diff --git a/a b/a\n', ?)",
            )
            .bind(id)
            .bind(updated_at)
            .execute(pool)
            .await
            .unwrap();
        };

        seed("pr-open-old", "open", old).await;
        seed("pr-merged-recent", "merged", recent).await;
        seed("pr-merged-old", "merged", old).await;
        seed("pr-closed-old", "closed", old).await;

        // Add a historical revision snapshot on `pr-merged-old` that cannot be
        // restored by reopening and must be preserved across cache expiration.
        sqlx::query(
            "INSERT INTO pr_diffs(item_id, head_sha, base_sha, base_ref, raw_diff, updated_at)
             VALUES('pr-merged-old', 'sha0-historical', 'base', 'main', 'diff --git a/old b/old\n', ?)",
        )
        .bind(old - 3600)
        .execute(pool)
        .await
        .unwrap();

        let expired = expire_closed_pr_caches(pool, now).await.expect("expire");
        assert_eq!(expired, 2);

        for (id, expect_pending, expect_head_diffs) in [
            ("pr-open-old", 0i64, 1i64),
            ("pr-merged-recent", 0i64, 1i64),
            ("pr-merged-old", 1i64, 0i64),
            ("pr-closed-old", 1i64, 0i64),
        ] {
            let pending: i64 =
                sqlx::query_scalar("SELECT detail_pending FROM pr_list_cache WHERE item_id = ?1")
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            let head_diffs: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pr_diffs WHERE item_id = ?1 AND head_sha = 'sha1'",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(pending, expect_pending, "detail_pending mismatch for {id}");
            assert_eq!(
                head_diffs, expect_head_diffs,
                "current head diff mismatch for {id}"
            );
        }

        let historical_diffs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pr_diffs WHERE item_id = 'pr-merged-old' AND head_sha = 'sha0-historical'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(historical_diffs, 1);

        // Running expiration again is a no-op once only historical snapshots remain.
        let second_pass = expire_closed_pr_caches(pool, now)
            .await
            .expect("second expire");
        assert_eq!(second_pass, 0);
    }

    #[tokio::test]
    async fn expire_closed_pr_caches_serializes_concurrent_writers_without_sqlite_busy() {
        use std::sync::Arc;
        use tokio::sync::Barrier;

        let tmp = tempfile::tempdir().expect("tempdir");
        let db = coranto_db::Database::open(&tmp.path().join("expire-concurrent.db"))
            .await
            .expect("open wal db");
        let pool = db.pool();
        let now: i64 = 2_000_000_000;
        let old = now - CLOSED_PR_CACHE_TTL_SECS - 60;

        sqlx::query(
            "INSERT INTO repositories(id, slug, display_name, protocol, created_at, updated_at)
             VALUES('r1', 'org/repo', 'repo', 'github_pr', 1, 1)",
        )
        .execute(pool)
        .await
        .unwrap();

        const EXPIRED_COUNT: usize = 24;
        for idx in 0..EXPIRED_COUNT {
            let id = format!("pr-closed-{idx}");
            sqlx::query(
                "INSERT INTO items(id, repo_id, protocol, external_id, role, title, author_name, latest_revision, status, triage_state, created_at, updated_at)
                 VALUES(?1, 'r1', 'github_pr', ?1, 'authored', ?1, 'alice', 'sha1', 'closed', 'inbox', 1, ?2)",
            )
            .bind(&id)
            .bind(old)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO pr_list_cache(item_id, fingerprint, paths_json, checks_state, comment_count, detail_pending)
                 VALUES(?1, 'fp', '[]', 'none', 0, 0)",
            )
            .bind(&id)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO pr_diffs(item_id, head_sha, base_sha, base_ref, raw_diff, updated_at)
                 VALUES(?1, 'sha1', 'base', 'main', 'diff --git a/a b/a\n', ?2)",
            )
            .bind(&id)
            .bind(old)
            .execute(pool)
            .await
            .unwrap();
        }

        const EXPIRE_WORKERS: usize = 6;
        const AUDIT_WORKERS: usize = 2;
        let barrier = Arc::new(Barrier::new(EXPIRE_WORKERS + AUDIT_WORKERS));
        let mut expire_tasks = Vec::with_capacity(EXPIRE_WORKERS);
        let mut writer_tasks = Vec::with_capacity(AUDIT_WORKERS);

        for _ in 0..EXPIRE_WORKERS {
            let pool = pool.clone();
            let barrier = Arc::clone(&barrier);
            expire_tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                expire_closed_pr_caches(&pool, now).await
            }));
        }

        for worker in 0..AUDIT_WORKERS {
            let db = db.clone();
            let barrier = Arc::clone(&barrier);
            writer_tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                let mut tx = db.begin_immediate().await.expect("begin_immediate");
                coranto_db::store::append_audit_log_tx(
                    &mut tx,
                    &coranto_db::NewAuditLogEntry {
                        created_at: now + worker as i64,
                        actor: "test".to_owned(),
                        event_type: coranto_core::AuditEventKind::HumanDraftEdit,
                        item_id: None,
                        payload_json: format!(r#"{{"worker":{worker}}}"#),
                    },
                )
                .await
                .expect("append audit log");
                tx.commit().await.expect("commit audit log");
            }));
        }

        let mut total_expired = 0u64;
        for task in expire_tasks {
            let count = task.await.expect("join expire task").expect(
                "expire_closed_pr_caches must wait on BEGIN IMMEDIATE instead of SQLITE_BUSY",
            );
            total_expired += count;
        }
        for task in writer_tasks {
            task.await.expect("join writer task");
        }

        assert_eq!(total_expired, EXPIRED_COUNT as u64);
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM pr_diffs WHERE head_sha = 'sha1'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(db.list_audit_logs().await.unwrap().len(), AUDIT_WORKERS);
        db.close().await;
    }
}
