//! Trusted prewarm publisher independent of the PR under review. In particular,
//! never seed shared reviews from a fork's origin remote.
use super::*;
use crate::{managed_git, secret_file::ensure_private_dir};
use coranto_cli::CliSpec;
use coranto_db::RepositoryRecord;
use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 3600);

pub(super) fn directory(repo: &RepositoryRecord) -> Result<PathBuf, String> {
    let root = managed_git::cache_root(repo).ok_or("Repository has no compiler cache")?;
    let dir = root.join("cmake-v1");
    for path in [root.parent().ok_or("Missing cache parent")?, &root, &dir] {
        ensure_private_dir(path).map_err(|e| e.to_string())?;
    }
    Ok(dir)
}

fn validate_upstream_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Invalid upstream remote URL".into());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "Invalid upstream remote URL")?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Upstream remote URL must be a clean https URL without credentials".into());
    }
    Ok(trimmed.to_owned())
}

fn is_valid_github_slug(slug: &str) -> bool {
    let Some((owner, name)) = slug.split_once('/') else {
        return false;
    };
    !name.contains('/')
        && [owner, name].iter().all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

fn github_slug_matches_url(url_str: &str, slug: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url_str) else {
        return false;
    };
    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        return false;
    }
    let path = parsed.path().trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    path.eq_ignore_ascii_case(slug)
}

fn select_upstream_url(
    repo_slug: &str,
    upstream_remote: Option<&str>,
    origin_remote: Option<&str>,
) -> Result<String, String> {
    let github_slug = is_valid_github_slug(repo_slug);
    for candidate in [upstream_remote, origin_remote].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        // SSH remotes cannot be fetched under `protocol.allow=never` HTTPS-only policy.
        if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
            if github_slug {
                continue;
            }
            return Err("Upstream remote URL must use https".into());
        }
        let validated = validate_upstream_url(trimmed)?;
        if !github_slug || github_slug_matches_url(&validated, repo_slug) {
            return Ok(validated);
        }
    }
    if github_slug {
        return validate_upstream_url(&format!("https://github.com/{repo_slug}.git"));
    }
    Err("Cannot determine a safe HTTPS upstream URL for repository".into())
}

async fn read_git_remote(
    state: &AppState,
    checkout: &Path,
    remote: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    let spec = git_spec(state, checkout)
        .args(["remote", "get-url", remote])
        .timeout(Duration::from_secs(10));
    state
        .runtime
        .cli_runner
        .run_checked_with_cancel(&spec, cancel.child_token())
        .await
        .ok()
        .map(|out| out.stdout_lossy().trim().to_owned())
        .filter(|s| !s.is_empty())
}

async fn resolve_upstream_url(
    state: &AppState,
    repo: &RepositoryRecord,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let (upstream, origin) = if let Some(local) = repo.local_git_path.as_deref() {
        let checkout = Path::new(local);
        if checkout.is_dir() {
            let upstream = read_git_remote(state, checkout, "upstream", cancel).await;
            let origin = read_git_remote(state, checkout, "origin", cancel).await;
            (upstream, origin)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };
    select_upstream_url(&repo.slug, upstream.as_deref(), origin.as_deref())
}

pub(super) fn publish(objects: &Path, seed: &Path, inherited: bool) -> Result<(), String> {
    if !fs::symlink_metadata(objects).map_err(err)?.is_dir()
        || fs::read_dir(objects).map_err(err)?.next().is_none()
    {
        return Err("基线未生成可共享缓存".into());
    }
    if inherited {
        mark_local(objects).map_err(err)?;
    }
    if let Err(e) = fs::rename(objects, seed) {
        if !fs::symlink_metadata(seed).is_ok_and(|m| m.is_dir()) {
            return Err(err(e));
        }
    }
    Ok(())
}

fn fresh(file: &Path, now: SystemTime, interval: Duration) -> bool {
    fs::symlink_metadata(file)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| now.duration_since(m.modified().ok()?).ok())
        .is_some_and(|age| age < interval)
}

fn current(dir: &Path) -> Option<PathBuf> {
    let pointer = dir.join("main-current");
    if !fs::symlink_metadata(&pointer).ok()?.is_file() {
        return None;
    }
    let name = fs::read_to_string(pointer).ok()?;
    if name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let path = dir.join(name);
    fs::symlink_metadata(&path).ok()?.is_dir().then_some(path)
}

const HISTORY: Duration = Duration::from_secs(30 * DAY.as_secs());

// Week boundaries are Monday 00:00 UTC. The Unix epoch was a Thursday.
fn week(time: SystemTime) -> u64 {
    (time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / DAY.as_secs()
        + 3)
        / 7
}

#[derive(Default)]
struct History {
    retained: Vec<PathBuf>,
    expired: Vec<PathBuf>,
}

// Use publication time, never the last read or the most recent daily check.
// Only directories marked by the trusted main publisher participate.
fn history(dir: &Path, active: &Path, now: SystemTime) -> std::io::Result<History> {
    let mut entries = Vec::new();
    let mut weeks = std::collections::HashSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.len() != 64
            || !name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let path = entry.path();
        let marker = match fs::symlink_metadata(path.join(".coranto-main")) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let published = marker.modified()?;
        if path == active {
            weeks.insert(week(published));
        } else if published <= now {
            entries.push((published, path));
        }
    }
    entries.sort_unstable();
    let mut result = History::default();
    for (published, path) in entries.into_iter().rev() {
        if now.duration_since(published).is_ok_and(|age| age < HISTORY)
            && weeks.insert(week(published))
        {
            result.retained.push(path);
        } else {
            result.expired.push(path);
        }
    }
    Ok(result)
}

pub(super) fn review_seeds(dir: &Path, active: PathBuf) -> Vec<PathBuf> {
    let older = history(dir, &active, SystemTime::now()).unwrap_or_else(|error| {
        tracing::warn!("Cannot list LLVM cache history: {error}");
        History::default()
    });
    std::iter::once(active).chain(older.retained).collect()
}

fn collect_old(dir: &Path, now: SystemTime) -> std::io::Result<()> {
    let Some(active) = current(dir) else {
        return Ok(());
    };
    for path in history(dir, &active, now)?.expired {
        let trash = tempfile::tempdir_in(dir)?;
        fs::rename(path, trash.path().join("entry"))?;
        trash.close()?;
    }
    Ok(())
}

fn record(file: &Path, value: &str) -> Result<(), String> {
    let tmp = tempfile::NamedTempFile::new_in(file.parent().ok_or("cache path")?).map_err(err)?;
    fs::write(tmp.path(), value).map_err(err)?;
    tmp.persist(file).map_err(|e| err(e.error))?;
    Ok(())
}

pub(crate) async fn worker(state: AppState) {
    // Start after boot. Persist the check time across daemon restarts.
    let mut timer = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(60),
        Duration::from_secs(900),
    );
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        let Ok(_permit) = state.runtime.updates.admit() else {
            continue;
        };
        let Ok(repos) = state.db.list_repositories().await else {
            continue;
        };
        for repo in repos {
            if state.shutdown.is_cancelled() {
                return;
            }
            let Some(preset) = presets::for_repo_slug(&repo.slug).filter(|p| p.supports_prewarm)
            else {
                continue;
            };
            if managed_git::cache_root(&repo).is_none() {
                continue;
            }
            let Ok(dir) = directory(&repo) else { continue };
            let now = SystemTime::now();
            if !fresh(&dir.join("main-current"), now, DAY)
                && !fresh(&dir.join("main-attempt"), now, Duration::from_secs(3600))
            {
                let _use = state.services.storage.1.read().await;
                if let Err(reason) = warm(&state, &repo, preset, &dir, &state.shutdown, None).await
                {
                    tracing::warn!(
                        "{} main cache refresh failed: {reason}",
                        preset.display_name
                    );
                }
            }
            // Retry deferred cleanup even when main has not changed or is offline.
            if let Ok(guard) = state.services.storage.1.clone().try_write_owned() {
                let cleanup = tokio::task::spawn_blocking(move || {
                    let _guard = guard;
                    collect_old(&dir, SystemTime::now())
                })
                .await;
                if !matches!(cleanup, Ok(Ok(()))) {
                    tracing::warn!("LLVM cache cleanup deferred");
                }
            }
            state.services.storage.invalidate().await;
        }
    }
}

pub(super) async fn for_review(
    state: &AppState,
    repo: &RepositoryRecord,
    preset: &ProjectPreset,
    dir: &Path,
    cancel: &CancellationToken,
    progress: &ReviewProgress,
) -> Result<PathBuf, String> {
    // A build in progress must not block readers of the last published generation.
    if let Some(seed) = current(dir) {
        progress(
            "review_cache",
            format!("已挂载 {} main 共享编译缓存", preset.display_name),
        );
        return Ok(seed);
    }
    progress(
        "review_test",
        format!("准备 {} main 共享编译缓存", preset.display_name),
    );
    warm(state, repo, preset, dir, cancel, Some(progress)).await
}

async fn warm(
    state: &AppState,
    repo: &RepositoryRecord,
    preset: &ProjectPreset,
    dir: &Path,
    cancel: &CancellationToken,
    progress: Option<&ReviewProgress>,
) -> Result<PathBuf, String> {
    let pointer = dir.join("main-current");
    let lock = state.review.build_tasks.prewarm_lock(&pointer);
    let _publisher = tokio::select! {
        _ = cancel.cancelled() => return Err("预编译已取消".into()),
        guard = lock.lock() => guard,
    };
    if let Some(path) = current(dir) {
        if progress.is_some() || fresh(&pointer, SystemTime::now(), DAY) {
            return Ok(path);
        }
    }
    record(&dir.join("main-attempt"), "")?;
    tracing::info!("Checking {} main for {}", preset.display_name, repo.id);
    let (git, sha) = fetch_main(state, repo, preset, dir, cancel).await?;
    let targets = preset.prewarm_targets();
    let name = key(&sha, Some(preset), &targets)?;
    let seed = dir.join(&name);
    if !fs::symlink_metadata(&seed).is_ok_and(|m| m.is_dir()) {
        let root = coranto_worktree::path::ensure_worktree_root(state.review.worktrees.root())
            .map_err(|e| e.to_string())?;
        let source = tempfile::Builder::new()
            .prefix("prewarm-main-")
            .tempdir_in(root)
            .map_err(err)?;
        let out = tempfile::Builder::new()
            .prefix("build-")
            .tempdir_in(dir)
            .map_err(err)?;
        let spec = git_spec(state, &git)
            .env("GIT_INDEX_FILE", out.path().join("index"))
            .env("GIT_WORK_TREE", source.path())
            .args(["checkout", "--force", &sha, "--", "."]);
        state
            .runtime
            .cli_runner
            .run_checked_with_cancel(&spec, cancel.child_token())
            .await
            .map_err(|_| format!("{} main checkout failed", preset.display_name))?;
        let fallback = if supports_local_layout(state, cancel).await {
            previous(dir)
        } else {
            None
        };
        let objects = out.path().join(if fallback.is_some() {
            "local"
        } else {
            "objects"
        });
        fs::create_dir(&objects).map_err(err)?;
        let jobs = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
        let mut args = vec!["-C".into(), BUILD.into(), format!("-j{jobs}")];
        args.extend(targets);
        for (program, args) in [
            ("cmake", configure(Some(preset))),
            ("ninja", args),
            ("ccache", words("--print-log-stats")),
        ] {
            tracing::info!("{} main {sha} prewarm: {program}", preset.display_name);
            if let Some(report) = progress {
                report("review_test", format!("基线 {} · {program}", &sha[..12]));
            }
            let mut spec = CliSpec::new(tool(program))
                .env_clear()
                .args(args)
                .cwd(source.path())
                .timeout(Duration::from_secs(7200));
            for (k, v) in environment(fallback.as_slice()) {
                spec = spec.env(k, v);
            }
            let mut sandbox = coranto_sandbox::SandboxSpec::new(
                state.runtime.sandbox_config.clone(),
                state.review.worktrees.root(),
                source.path(),
            )
            .isolated_build_layout()
            .temp_dir(out.path());
            if let Some(old) = &fallback {
                sandbox = sandbox.ro_bind(old);
            }
            let wrapped = sandbox.wrap_cli_spec(&spec).map_err(|e| e.to_string())?;
            let output = state
                .runtime
                .cli_runner
                .run_checked_with_cancel(&wrapped.cli_spec, cancel.child_token())
                .await
                .map_err(|_| {
                    format!(
                        "{} main {} {program} failed",
                        preset.display_name,
                        &sha[..12]
                    )
                })?;
            if program == "ccache" {
                let report = format!("基线 {} · {}", &sha[..12], stats(&output.stdout_lossy()));
                tracing::info!("{report}");
                if let Some(send) = progress {
                    send("review_cache", report);
                }
            }
        }
        if cancel.is_cancelled() {
            return Err("预编译已取消".into());
        }
        publish(&objects, &seed, fallback.is_some())?;
        fs::File::create_new(seed.join(".coranto-main")).map_err(err)?;
    }
    record(&pointer, &name)?;
    tracing::info!("LLVM main {sha} cache ready for {}", repo.id);
    Ok(seed)
}

pub(crate) fn git_spec(state: &AppState, path: &Path) -> CliSpec {
    CliSpec::new(&state.runtime.git_bin)
        .cwd(path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
        ])
        .timeout(Duration::from_secs(600))
}

async fn fetch_main(
    state: &AppState,
    repo: &RepositoryRecord,
    preset: &ProjectPreset,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<(PathBuf, String), String> {
    if let Some(managed) = managed_git::ManagedGit::for_repo(
        repo,
        &state.runtime.cli_runner,
        &state.runtime.git_bin,
        state.runtime.cli_timeout,
        cancel.child_token(),
    )
    .map_err(|e| e.to_string())?
    {
        let tip = managed
            .target_tip("main")
            .await
            .map_err(|e| e.to_string())?;
        if !coranto_core::is_valid_commit_sha_40(&tip) {
            return Err("Invalid main commit".into());
        }
        return Ok((
            managed_git::managed_path(repo).ok_or("Missing Git store")?,
            tip,
        ));
    }
    let upstream = resolve_upstream_url(state, repo, cancel).await?;
    // A shallow mirror keeps updates out of the user's index, refs and FETCH_HEAD.
    let git = dir.parent().ok_or("Missing cache parent")?.join("main.git");
    ensure_private_dir(&git).map_err(|e| e.to_string())?;
    let mut tip = String::new();
    for args in [
        vec!["init", "--bare", "--quiet"],
        vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--depth=1",
            upstream.as_str(),
            "+refs/heads/main:refs/heads/main",
        ],
        vec!["rev-parse", "--verify", "refs/heads/main^{commit}"],
    ] {
        let spec = git_spec(state, &git).args(args);
        tip = state
            .runtime
            .cli_runner
            .run_checked_with_cancel(&spec, cancel.child_token())
            .await
            .map_err(|_| format!("Failed to synchronize {} main", preset.display_name))?
            .stdout_lossy()
            .trim()
            .to_string();
    }
    if !coranto_core::is_valid_commit_sha_40(&tip) {
        return Err("Invalid main commit".into());
    }
    Ok((git, tip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_time_survives_restarts_and_does_not_slide_on_reads() {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("main-current");
        assert!(!fresh(&marker, SystemTime::now(), DAY));
        record(&marker, &"a".repeat(64)).unwrap();
        let checked = fs::metadata(&marker).unwrap().modified().unwrap();
        assert!(fresh(&marker, checked + DAY - Duration::from_secs(1), DAY));
        assert!(!fresh(&marker, checked + DAY, DAY));
        assert!(!fresh(&marker, checked - DAY, DAY));
    }

    #[test]
    fn two_reviews_keep_the_published_seed_until_refresh_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let pointer = dir.join("main-current");
        let old = "a".repeat(64);
        let next = "b".repeat(64);
        let scratch = dir.join("build-staging");
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("object"), "compiled").unwrap();
        publish(&scratch, &dir.join(&old), false).unwrap();
        record(&pointer, &old).unwrap();
        let first = current(dir).unwrap();
        fs::create_dir(&scratch).unwrap();
        assert!(publish(&scratch, &dir.join(&next), false).is_err());
        assert_eq!(current(dir).unwrap(), first);
        fs::write(scratch.join("object"), "new").unwrap();
        publish(&scratch, &dir.join(&next), true).unwrap();
        assert_eq!(current(dir).unwrap(), first);
        record(&pointer, &next).unwrap();
        let second = current(dir).unwrap();
        assert_ne!(first, second);
        assert!(first.join("object").exists());
        for seed in [first, second] {
            assert!(environment(&[seed])["CCACHE_REMOTE_STORAGE"].ends_with("|read-only"));
        }
        record(&pointer, "../outside").unwrap();
        assert!(current(dir).is_none());
    }

    #[test]
    fn weekly_history_is_read_only_newest_first_and_expires_after_thirty_days() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        // Wednesday. Ages 3 and 8 fall in the same preceding UTC week.
        let now = SystemTime::UNIX_EPOCH + DAY * 69;
        let make = |id: &str, age| {
            let path = dir.join(id.repeat(64));
            fs::create_dir(&path).unwrap();
            fs::File::create(path.join(".coranto-main"))
                .unwrap()
                .set_modified(now - DAY * age)
                .unwrap();
            path
        };
        let active = make("a", 0);
        let same = make("b", 1);
        let recent = make("c", 3);
        let duplicate = make("d", 8);
        let oldest = make("e", 29);
        let stale = make("f", 30);
        let other = dir.join("1".repeat(64));
        fs::create_dir(&other).unwrap();
        record(&dir.join("main-current"), &"a".repeat(64)).unwrap();
        let kept = history(dir, &active, now).unwrap().retained;
        assert_eq!(kept, [recent.clone(), oldest.clone()]);
        mark_local(&recent).unwrap();
        let env = environment(&kept);
        assert_eq!(
            env["CCACHE_REMOTE_STORAGE"],
            format!("{} {}", read_only_cache(&recent), read_only_cache(&oldest))
        );
        assert_eq!(
            env["CCACHE_REMOTE_STORAGE"].matches("|read-only").count(),
            2
        );
        collect_old(dir, now).unwrap();
        assert!(active.exists() && recent.exists() && oldest.exists() && other.exists());
        assert!(!same.exists() && !duplicate.exists() && !stale.exists());
        collect_old(dir, now + HISTORY).unwrap();
        assert!(active.exists() && other.exists());
        assert!(!recent.exists() && !oldest.exists());
    }

    #[test]
    fn external_llvm_can_own_a_cache_but_not_a_managed_checkout() {
        let mut repo = RepositoryRecord {
            id: "repo-0123456789abcdef".into(),
            slug: "llvm/llvm-project".into(),
            display_name: "LLVM".into(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: Some("/external/project".into()),
            pinned_slot: None,
            created_at: 0,
            updated_at: 0,
        };
        assert!(managed_git::managed_path(&repo).is_none());
        let cache = managed_git::cache_root(&repo).unwrap();
        assert!(cache.ends_with("coranto/repositories/repo-0123456789abcdef"));
        repo.local_git_path = None;
        assert!(managed_git::cache_root(&repo).is_none());
        repo.local_git_path = Some("/other/checkout".into());
        repo.slug = "other/project".into();
        assert!(managed_git::cache_root(&repo).is_none());
    }

    #[test]
    fn resolves_and_validates_upstream_urls_without_trusting_fork_origin() {
        // Matching upstream remote wins.
        assert_eq!(
            select_upstream_url(
                "llvm/llvm-project",
                Some("https://github.com/llvm/llvm-project.git"),
                Some("https://github.com/alice/llvm-project.git"),
            )
            .unwrap(),
            "https://github.com/llvm/llvm-project.git"
        );
        // Fork origin is never trusted to seed the shared cache; derives canonical slug URL.
        assert_eq!(
            select_upstream_url(
                "llvm/llvm-project",
                None,
                Some("https://github.com/alice/llvm-project.git"),
            )
            .unwrap(),
            "https://github.com/llvm/llvm-project.git"
        );
        // SSH remote falls back to HTTPS canonical slug URL.
        assert_eq!(
            select_upstream_url(
                "llvm/llvm-project",
                Some("git@github.com:llvm/llvm-project.git"),
                None,
            )
            .unwrap(),
            "https://github.com/llvm/llvm-project.git"
        );
        // Reject credential-bearing or non-HTTPS remote URLs fail-closed.
        assert!(select_upstream_url(
            "llvm/llvm-project",
            Some("https://user:pass@github.com/llvm/llvm-project.git"),
            None,
        )
        .is_err());
        assert!(validate_upstream_url("http://github.com/llvm/llvm-project.git").is_err());
        assert!(validate_upstream_url("file:///etc/passwd").is_err());
        assert!(validate_upstream_url("--upload-pack=evil").is_err());
    }
}
