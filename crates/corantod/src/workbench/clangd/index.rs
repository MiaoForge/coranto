//! The immutable lower layer contains clangd's own digest-checked shards.
//! Only the publisher gets a writable directory outside the namespace.
use super::*;
use crate::{secret_file::ensure_private_dir, session::unix_secs_now as now};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    sync::Mutex as Lock,
};

const DAY: u64 = 86400;
#[derive(Default)]
struct Job {
    publisher: Option<Monitor>,
    cancel: Option<CancellationToken>,
}
#[derive(Default)]
struct Registry {
    jobs: HashMap<String, Job>,
    editor: Option<(String, Option<String>, Monitor)>,
}
#[derive(Clone, Default)]
pub(super) struct Jobs(Arc<Lock<Registry>>);
impl Jobs {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn attach(&self, id: &str, key: Option<String>) -> Monitor {
        let monitor = Monitor::new(IndexProgress {
            phase: if key.is_some() { "loading" } else { "dynamic" }.into(),
            ..Default::default()
        });
        self.registry().editor = Some((id.into(), key, monitor.clone()));
        monitor
    }
}

pub(crate) fn directory(id: &str) -> Option<PathBuf> {
    Some(
        crate::managed_git::path_for(id)?
            .parent()?
            .join("clangd-v1"),
    )
}

fn snapshots(dir: &FsPath) -> Vec<IndexSnapshot> {
    let mut out = vec![];
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let key = name.to_string_lossy();
        if key.len() != 64
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let Ok(data) = fs::read(entry.path().join("manifest.json")) else {
            continue;
        };
        if let Ok(s) = serde_json::from_slice::<IndexSnapshot>(&data) {
            if s.key == key
                && entry
                    .path()
                    .join("index")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
            {
                out.push(s);
            }
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.published));
    out
}
fn current(dir: &FsPath) -> Option<String> {
    fs::read_to_string(dir.join("current")).ok()
}
fn checked(dir: &FsPath) -> u64 {
    fs::read_to_string(dir.join("checked"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default()
}
fn atomic(dir: &FsPath, name: &str, data: &[u8]) -> io::Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data)?;
    f.persist(dir.join(name))?;
    Ok(())
}

pub(super) fn copy_idx_shards(src: &FsPath, dst: &FsPath, atomic_write: bool) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    let entries = match fs::read_dir(src) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let name = FsPath::new(&file_name);
        if name.extension().and_then(|s| s.to_str()) != Some("idx")
            || name.components().count() != 1
        {
            continue;
        }
        let src_path = entry.path();
        if !fs::symlink_metadata(&src_path)?.file_type().is_file() {
            continue;
        }
        let dst_path = dst.join(&file_name);
        if atomic_write {
            let mut input = fs::File::open(&src_path)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dst)?;
            io::copy(&mut input, &mut tmp)?;
            tmp.persist(&dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn fingerprint(project: &Project, clangd_bin: &FsPath) -> io::Result<String> {
    // Don't hash a multi-megabyte compilation database on every completion.
    let mut key = format!("{:?}", project.directory);
    for path in [
        project.directory.join("compile_commands.json"),
        clangd_bin.to_path_buf(),
    ] {
        let meta = fs::metadata(path)?;
        key.push_str(&format!("{}:{:?}", meta.len(), meta.modified()?));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            key.push_str(&format!(
                ":{}:{}:{}",
                meta.ino(),
                meta.ctime(),
                meta.ctime_nsec()
            ));
        }
    }
    Ok(sha256_hex(&key))
}

pub(super) fn select(p: &mut Project, id: &str, base: Option<&str>) -> Option<String> {
    if p.database == "fallback" {
        return None;
    }
    let dir = directory(id)?;
    let key = current(&dir)?;
    let clangd_bin = resolve_clangd_bin().ok()?;
    let config = fingerprint(p, &clangd_bin).ok()?;
    let candidates = snapshots(&dir);
    let s = candidates
        .iter()
        .filter(|s| s.config == config)
        .min_by_key(|s| (Some(s.revision.as_str()) != base, s.key != key))?;
    p.mode = Mode::Shared(dir.join(&s.key));
    Some(s.key.clone())
}

fn prune(dir: &FsPath, manual: bool) -> io::Result<()> {
    prune_at(dir, manual, now())
}
fn prune_at(dir: &FsPath, manual: bool, instant: u64) -> io::Result<()> {
    let active = current(dir);
    let mut weeks = HashSet::new();
    for s in snapshots(dir) {
        let first = weeks.insert((s.published / DAY + 3) / 7);
        if active.as_ref() != Some(&s.key)
            && (manual || !first || instant.saturating_sub(s.published) > 30 * DAY)
        {
            let path = dir.join(s.key);
            match lock(&path, false) {
                Ok(_guard) => fs::remove_dir_all(path)?,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

pub(super) async fn primary(state: &AppState, id: &str) -> Result<PathBuf, HttpError> {
    let (_, available, root) = checkout_root(state, id, None).await?;
    let common = git(state, &root)
        .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .await?;
    available
        .iter()
        .map(|w| PathBuf::from(&w.path))
        .find(|p| p.join(".git") == FsPath::new(common.trim_end()))
        .ok_or_else(|| invalid("No registered primary checkout"))
}

fn stage(dir: &FsPath, seed: Option<PathBuf>, fresh: bool) -> io::Result<PathBuf> {
    let path = dir.join("pending");
    if fresh && path.exists() {
        fs::remove_dir_all(&path)?;
    }
    if !path.exists() {
        let tmp = tempfile::tempdir_in(dir)?;
        let index = tmp.path().join("index");
        fs::create_dir(&index)?;
        if let Some(seed) = seed.filter(|_| !fresh) {
            for entry in fs::read_dir(seed.join("index"))? {
                let e = entry?;
                if e.file_type()?.is_file() && e.path().extension().is_some_and(|s| s == "idx") {
                    fs::copy(e.path(), index.join(e.file_name()))?;
                }
            }
        }
        fs::rename(tmp.path(), &path)?;
    }
    if !path.symlink_metadata()?.is_dir() || !path.join("index").symlink_metadata()?.is_dir() {
        return Err(malformed());
    }
    Ok(path)
}

struct ShardSyncGuard {
    src: PathBuf,
    dst: PathBuf,
}
impl Drop for ShardSyncGuard {
    fn drop(&mut self) {
        let _ = copy_idx_shards(&self.src, &self.dst, true);
    }
}

async fn collect(
    p: Project,
    sandbox_config: SandboxConfig,
    clangd_bin: PathBuf,
    stage_index: PathBuf,
    monitor: Monitor,
) -> io::Result<IndexProgress> {
    let mut status = monitor.subscribe();
    let uri = Url::from_file_path(p.mount.join("coranto-index.cpp"))
        .map_err(|_| malformed())?
        .to_string();
    let scratch = tempfile::Builder::new()
        .prefix("coranto-clangd-")
        .tempdir()?;
    let scratch_index = scratch
        .path()
        .join("cdb")
        .join(".cache")
        .join("clangd")
        .join("index");
    let mut client = Client::start_with_scratch(
        p,
        sandbox_config,
        Some(clangd_bin),
        scratch,
        uri.clone(),
        monitor,
    )
    .await?;
    // Declared after `client` so shards sync back before `client._scratch` is dropped.
    let sync_guard = ShardSyncGuard {
        src: scratch_index,
        dst: stage_index,
    };
    client.sync(uri, "cpp", String::new(), true).await?;
    wait_for_index(&mut status).await?;
    client
        .send(json!({"id":2,"method":"shutdown","params":null}))
        .await?;
    while client.transport.next().await?["id"] != 2 {}
    client.send(json!({"method":"exit"})).await?;
    if !client._child.wait().await?.success() {
        return Err(malformed());
    }
    copy_idx_shards(&sync_guard.src, &sync_guard.dst, true)?;
    std::mem::forget(sync_guard);
    let stats = status.borrow().clone();
    if stats.queued == 0 {
        return Err(malformed());
    }
    Ok(stats)
}

struct FailureCheckpoint<'a>(&'a FsPath, &'a Monitor);
impl Drop for FailureCheckpoint<'_> {
    fn drop(&mut self) {
        let failed = self.1.borrow().failed;
        if failed > 0 {
            let previous = fs::read_to_string(self.0.join("failures"))
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let _ = atomic(
                self.0,
                "failures",
                failed.max(previous).to_string().as_bytes(),
            );
        }
    }
}

async fn publish(
    state: &AppState,
    id: &str,
    dir: &FsPath,
    fresh: bool,
    scheduled: bool,
    monitor: Monitor,
) -> Result<(), String> {
    let root = primary(state, id)
        .await
        .map_err(|_| "Primary checkout unavailable")?;
    let mut p = Project::new(root.clone(), root.clone());
    if p.database == "fallback" {
        return Err("Missing compile_commands.json".into());
    }
    let clangd_bin = resolve_clangd_bin().map_err(err)?;
    let config = fingerprint(&p, &clangd_bin).map_err(err)?;
    let mirror = dir.with_file_name("main.git");
    let upstream = scheduled && mirror.join("HEAD").is_file();
    let repo = if upstream { &mirror } else { &root };
    let revision = git(state, repo)
        .resolve("refs/heads/main")
        .await
        .map_err(|_| "Cannot resolve main")?;
    ensure_private_dir(dir).map_err(err)?;
    let _lock = lock(dir, false).map_err(err)?;
    atomic(dir, "checked", now().to_string().as_bytes()).map_err(err)?;
    let old = current(dir);
    let list = snapshots(dir);
    let seed = list
        .iter()
        .find(|s| s.config == config && Some(&s.key) == old.as_ref());
    if !fresh && seed.is_some_and(|s| s.revision == revision) {
        return prune(dir, false).map_err(err);
    }
    let version = state
        .runtime
        .cli_runner
        .run_checked(
            &CliSpec::new(&clangd_bin)
                .args(["--version"])
                .timeout(Duration::from_secs(5)),
        )
        .await
        .map_err(err)?
        .stdout_lossy()
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    let checkout = tempfile::tempdir_in(dir).map_err(err)?;
    let tree = checkout.path().join("tree");
    fs::create_dir(&tree).map_err(err)?;
    let spec = crate::handlers_agent::review::cmake::warm::git_spec(state, repo)
        .env("GIT_INDEX_FILE", checkout.path().join("git-index"))
        .env("GIT_WORK_TREE", &tree)
        .args(["checkout", "--force", &revision, "--", "."]);
    state
        .runtime
        .cli_runner
        .run_checked(&spec)
        .await
        .map_err(err)?;
    p.root = tree;
    p.database = "shared";
    let inherited = seed.map_or(0, |s| s.failed);
    let seed = seed.map(|s| dir.join(&s.key));
    let stamp = sha256_hex(&format!("{config}:{revision}"));
    let discard = fresh || fs::read_to_string(dir.join("pending-key")).is_ok_and(|k| k != stamp);

    let dest = dir.to_owned();
    let stage_lock = _lock.try_clone().map_err(err)?;
    let path = tokio::task::spawn_blocking(move || {
        let _guard = stage_lock;
        stage(&dest, seed, discard)
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    atomic(dir, "pending-key", stamp.as_bytes()).map_err(err)?;
    p.mode = Mode::Publish(path.clone());
    let before = fingerprint(&p, &clangd_bin).map_err(err)?;
    // A failed TU can still leave an idx shard. Do not silently drop the
    // coverage warning if a cancelled warmup resumes from those shards.
    let checkpoint = FailureCheckpoint(&path, &monitor);
    let stats = collect(
        p,
        state.runtime.sandbox_config.clone(),
        clangd_bin.clone(),
        path.join("index"),
        monitor.clone(),
    )
    .await
    .map_err(err)?;
    drop(checkpoint);
    if before != config
        || fingerprint(&Project::new(root.clone(), root), &clangd_bin).map_err(err)? != config
    {
        return Err("Compilation database changed".into());
    }
    let resumed = fs::read_to_string(path.join("failures"))
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or_default();
    let mut bytes = 0;
    let mut shards = 0;
    for e in fs::read_dir(path.join("index")).map_err(err)? {
        let e = e.map_err(err)?;
        if e.file_type().map_err(err)?.is_file() && e.path().extension().is_some_and(|s| s == "idx")
        {
            bytes += e.metadata().map_err(err)?.len();
            shards += 1;
        }
    }
    if shards == 0 || stats.failed >= stats.queued {
        return Err("No usable index".into());
    }
    let published = now();
    let key = sha256_hex(&format!(
        "{config}:{revision}:{:?}",
        std::time::SystemTime::now()
    ));
    let s = IndexSnapshot {
        key: key.clone(),
        revision,
        version,
        config,
        bytes,
        shards,
        published,
        commands: stats.queued,
        failed: if fresh {
            stats.failed
        } else {
            stats.failed.max(inherited).max(resumed)
        },
    };
    atomic(
        &path,
        "manifest.json",
        &serde_json::to_vec(&s).map_err(err)?,
    )
    .map_err(err)?;
    fs::rename(path, dir.join(&key)).map_err(err)?;
    atomic(dir, "current", key.as_bytes()).map_err(err)?;
    prune(dir, false).map_err(err)
}
fn err(e: impl ToString) -> String {
    e.to_string()
}
pub(super) struct ReadLease(fs::File);
impl ReadLease {
    pub(super) fn new(path: &FsPath) -> io::Result<Self> {
        lock(path, true).map(Self)
    }
}
impl Drop for ReadLease {
    fn drop(&mut self) {
        // Explicit unlock also releases the lock during a concurrent child's
        // brief fork/exec interval, before close-on-exec drops its duplicate.
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: the descriptor is owned by self until drop returns.
            unsafe {
                libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}
fn lock(dir: &FsPath, shared: bool) -> io::Result<fs::File> {
    let f = fs::File::open(dir)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: f owns the live descriptor for the entire call.
        if unsafe {
            libc::flock(
                f.as_raw_fd(),
                (if shared { libc::LOCK_SH } else { libc::LOCK_EX }) | libc::LOCK_NB,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(f)
}

fn launch(
    state: AppState,
    id: String,
    dir: PathBuf,
    fresh: bool,
    scheduled: bool,
) -> Option<tokio::task::JoinHandle<()>> {
    let permit = state.runtime.updates.admit().ok()?;
    let monitor = Monitor::new(IndexProgress {
        phase: "preparing".into(),
        ..Default::default()
    });
    let stop = state.shutdown.child_token();
    {
        let mut registry = state.workbench.clangd.jobs.registry();
        let job = registry.jobs.entry(id.clone()).or_default();
        if job.cancel.is_some() {
            return None;
        }
        job.cancel = Some(stop.clone());
        job.publisher = Some(monitor.clone());
    }
    Some(tokio::spawn(async move {
        let _permit = permit;
        let result = tokio::select! {
            _=stop.cancelled()=>Err("Cancelled".into()),
            result=timeout(Duration::from_secs(7200),publish(&state,&id,&dir,fresh,scheduled,monitor.clone()))=>result.unwrap_or_else(|_|Err("Indexing timed out".into())),
        };
        monitor.send_modify(|p| {
            p.phase = if stop.is_cancelled() {
                "cancelled"
            } else if result.is_err() {
                "failed"
            } else {
                "ready"
            }
            .into();
            if let Err(reason) = result {
                transport::log(p, reason)
            }
        });
        state.services.storage.invalidate().await;
        state
            .workbench
            .clangd
            .jobs
            .registry()
            .jobs
            .entry(id)
            .or_default()
            .cancel = None;
    }))
}

pub(crate) async fn worker(state: AppState) {
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(120),
        Duration::from_secs(900),
    );
    loop {
        tokio::select! {_=state.shutdown.cancelled()=>return,_=interval.tick()=>{}}
        let Ok(repos) = state.db.list_repositories().await else {
            continue;
        };
        for repo in repos {
            if state.shutdown.is_cancelled() {
                return;
            }
            if repo.local_git_path.is_none() || crate::managed_git::managed_path(&repo).is_some() {
                continue;
            }
            let Some(dir) = directory(&repo.id) else {
                continue;
            };
            if now().saturating_sub(checked(&dir)) < DAY {
                continue;
            }
            if let Some(task) = launch(state.clone(), repo.id, dir, false, true) {
                let _ = task.await;
            }
        }
    }
}

pub(crate) async fn handle(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(action): Json<IndexAction>,
) -> Result<Json<IndexStatus>, HttpError> {
    let dir = directory(&id).ok_or_else(|| invalid("Invalid repository"))?;
    let repo = state
        .db
        .get_repository(&id)
        .await
        .map_err(internal)?
        .ok_or_else(|| invalid("Unknown repository"))?;
    if repo.local_git_path.is_none() || crate::managed_git::managed_path(&repo).is_some() {
        return Err(invalid("Attach a local checkout first"));
    }
    let jobs = &state.workbench.clangd.jobs;
    match action {
        IndexAction::Check | IndexAction::Rebuild => {
            launch(
                state.clone(),
                id.clone(),
                dir.clone(),
                matches!(action, IndexAction::Rebuild),
                false,
            );
        }
        IndexAction::Cancel => {
            if let Some(stop) = jobs
                .registry()
                .jobs
                .get(&id)
                .and_then(|j| j.cancel.as_ref())
            {
                stop.cancel()
            }
        }
        IndexAction::Restart => {
            let mut active = state.workbench.clangd.active.lock().await;
            let mut r = jobs.registry();
            if r.editor.as_ref().is_some_and(|e| e.0 == id) {
                active.take();
                r.editor = None;
            }
        }
        IndexAction::Prune if dir.exists() => {
            let dest = dir.clone();
            tokio::task::spawn_blocking(move || {
                let _guard = lock(&dest, false)?;
                prune(&dest, true)
            })
            .await
            .map_err(internal)?
            .map_err(internal)?;
            state.services.storage.invalidate().await;
        }
        _ => {}
    }
    let r = jobs.registry();
    let job = r.jobs.get(&id);
    let editor = r
        .editor
        .as_ref()
        .filter(|e| e.0 == id && e.2.sender_count() > 1);
    Ok(Json(IndexStatus {
        running: job.is_some_and(|j| j.cancel.is_some()),
        publisher: job
            .and_then(|j| j.publisher.as_ref())
            .map(|p| p.borrow().clone())
            .unwrap_or_default(),
        service: editor.map(|e| e.2.borrow().clone()).unwrap_or_default(),
        mounted: editor.and_then(|e| e.1.clone()),
        current: current(&dir),
        snapshots: snapshots(&dir),
        checked: checked(&dir),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(dir: &FsPath, day: u64) -> String {
        let key = sha256_hex(&day.to_string());
        let path = dir.join(&key);
        fs::create_dir_all(path.join("index")).unwrap();
        let s = IndexSnapshot {
            key: key.clone(),
            revision: day.to_string(),
            version: "fixture".into(),
            config: "a".into(),
            bytes: 0,
            shards: 1,
            published: day * DAY,
            commands: 1,
            failed: 0,
        };
        atomic(&path, "manifest.json", &serde_json::to_vec(&s).unwrap()).unwrap();
        key
    }
    #[test]
    fn staging_is_independent_and_resumable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let key = snapshot(dir, 1);
        let seed = dir.join(&key);
        let file = seed.join("index/x.idx");
        fs::write(&file, b"base").unwrap();
        atomic(dir, "current", key.as_bytes()).unwrap();
        let path = stage(dir, Some(seed), false).unwrap().join("index/x.idx");
        assert_eq!(fs::read(&path).unwrap(), b"base");
        fs::write(&path, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"base");
        assert_eq!(current(dir), Some(key));
        stage(dir, None, false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        stage(dir, None, true).unwrap();
        assert!(!path.exists());
    }
    #[cfg(unix)]
    #[test]
    fn weekly_cleanup_preserves_active_and_mounted_snapshots() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let monday = 7004;
        let live = snapshot(dir, monday + 8);
        atomic(dir, "current", live.as_bytes()).unwrap();
        let old = snapshot(dir, monday - 31);
        let in_use = snapshot(dir, monday + 1);
        let stale = snapshot(dir, monday + 2);
        let latest = snapshot(dir, monday + 4);
        let lease = ReadLease::new(&dir.join(&in_use)).unwrap();
        prune_at(dir, false, (monday + 9) * DAY).unwrap();
        assert!(!dir.join(old).exists() && !dir.join(stale).exists());
        assert!(dir.join(&latest).exists() && dir.join(&in_use).exists());
        drop(lease);
        prune_at(dir, true, (monday + 9) * DAY).unwrap();
        assert_eq!(snapshots(dir).len(), 1);
        assert!(dir.join(live).exists());
    }

    #[cfg(unix)]
    #[test]
    fn copy_idx_shards_copies_regular_idx_files_and_skips_symlinks_and_non_idx() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst_direct = tmp.path().join("dst-direct");
        let dst_atomic = tmp.path().join("dst-atomic");
        let outside = tmp.path().join("outside.idx");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("valid.idx"), b"idx-bytes").unwrap();
        fs::write(src.join("ignore.txt"), b"nope").unwrap();
        fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, src.join("linked.idx")).unwrap();

        copy_idx_shards(&src, &dst_direct, false).unwrap();
        assert_eq!(
            fs::read(dst_direct.join("valid.idx")).unwrap(),
            b"idx-bytes"
        );
        assert!(!dst_direct.join("ignore.txt").exists());
        assert!(!dst_direct.join("linked.idx").exists());

        copy_idx_shards(&src, &dst_atomic, true).unwrap();
        assert_eq!(
            fs::read(dst_atomic.join("valid.idx")).unwrap(),
            b"idx-bytes"
        );
        assert!(!dst_atomic.join("ignore.txt").exists());
        assert!(!dst_atomic.join("linked.idx").exists());
    }
}
