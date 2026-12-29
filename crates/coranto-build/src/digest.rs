use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use coranto_cli::{CliOutput, CliRunner, CliSpec};
use coranto_core::is_credential_env_key;
use coranto_sandbox::{probe_sandbox_cached, SandboxConfig, SandboxProbe, SandboxSpec};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::error::BuildError;

/// Exact snapshot of a worktree's HEAD commit, staged index, and tracked+untracked contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeFingerprint {
    pub head_sha: String,
    pub tree_digest: String,
}

/// Applies credential and secret stripping to a [`CliSpec`] (including wildcard
/// prefixes such as `SMTP_*`, `GIT_SEND_EMAIL_*`, `CORANTO_BOOTSTRAP_SECRET*`,
/// `*_TOKEN`, `*_SECRET`, `*_PASSWORD`, and `*_API_KEY`).
pub fn strip_credentials(mut spec: CliSpec) -> CliSpec {
    for static_key in coranto_core::SCRUBBED_ENV_KEYS {
        spec = spec.env_remove(*static_key);
    }

    for (key, _) in std::env::vars_os() {
        let lossy = key.to_string_lossy();
        if is_credential_env_key(&lossy) {
            spec = spec.env_remove(key);
        }
    }
    spec
}

/// Builds a hardened git [`CliSpec`] with credential stripping, git override
/// env removal, disabled fsmonitor, and disabled quotepath.
fn git_spec(git_bin: &Path, cwd: &Path, timeout: Duration) -> CliSpec {
    let mut spec = strip_credentials(
        CliSpec::new(git_bin)
            .args(["-c", "core.quotepath=false", "-c", "core.fsmonitor=false"])
            .cwd(cwd)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env_remove("GIT_PAGER")
            .env_remove("PAGER")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_CONFIG_SYSTEM")
            .env_remove("GIT_CONFIG_NOSYSTEM")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_ATTR_NOSYSTEM")
            .env_remove("GIT_NO_REPLACE_OBJECTS")
            .env_remove("GIT_REPLACE_REF_BASE")
            .timeout(timeout),
    );
    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str() {
            if name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_") {
                spec = spec.env_remove(key);
            }
        }
    }
    spec
}

struct FingerprintSandboxCtx<'a> {
    config: &'a SandboxConfig,
    wt_root: &'a Path,
    worktree_path: &'a Path,
    probe: SandboxProbe,
    ro_binds: Vec<PathBuf>,
}

/// Resolves read-only gitdir/commondir directories referenced by a detached
/// worktree's root `.git` gitfile so `bwrap` (which hides host `/tmp`) can read
/// git metadata without granting write access outside the sandbox temp dir.
fn resolve_worktree_git_ro_binds(worktree_path: &Path) -> Vec<PathBuf> {
    let dot_git = worktree_path.join(".git");
    let Ok(meta) = fs::symlink_metadata(&dot_git) else {
        return Vec::new();
    };
    if !meta.file_type().is_file() {
        return Vec::new();
    }
    let Ok(raw) = fs::read_to_string(&dot_git) else {
        return Vec::new();
    };
    let Some(gitdir_raw) = raw
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    let gitdir_path = if Path::new(gitdir_raw).is_absolute() {
        PathBuf::from(gitdir_raw)
    } else {
        worktree_path.join(gitdir_raw)
    };
    let Ok(canon_gitdir) = fs::canonicalize(&gitdir_path) else {
        return Vec::new();
    };
    if !canon_gitdir.is_dir() || !canon_gitdir.join("HEAD").is_file() {
        return Vec::new();
    }
    let mut binds = vec![canon_gitdir.clone()];
    let commondir_file = canon_gitdir.join("commondir");
    if let Ok(common_meta) = fs::symlink_metadata(&commondir_file) {
        if common_meta.file_type().is_file() {
            if let Ok(common_raw) = fs::read_to_string(&commondir_file) {
                let trimmed = common_raw.trim();
                if !trimmed.is_empty() {
                    let common_path = if Path::new(trimmed).is_absolute() {
                        PathBuf::from(trimmed)
                    } else {
                        canon_gitdir.join(trimmed)
                    };
                    if let Ok(canon_common) = fs::canonicalize(&common_path) {
                        if canon_common.is_dir() && canon_common.join("objects").is_dir() {
                            if canon_gitdir.starts_with(&canon_common) {
                                // `canon_common` already covers `canon_gitdir` (standard
                                // `.git/worktrees/<name>` layout), so bind the parent once
                                // instead of mounting a parent over an existing child mount.
                                return vec![canon_common];
                            }
                            if !binds.iter().any(|p| p == &canon_common) {
                                binds.push(canon_common);
                            }
                        }
                    }
                }
            }
        }
    }
    binds
}

async fn run_fingerprint_git(
    runner: &CliRunner,
    inner_spec: &CliSpec,
    sandbox_ctx: Option<&FingerprintSandboxCtx<'_>>,
    cancel: CancellationToken,
) -> Result<CliOutput, BuildError> {
    if let Some(ctx) = sandbox_ctx {
        let mut builder = SandboxSpec::new(ctx.config.clone(), ctx.wt_root, ctx.worktree_path)
            .with_probe(ctx.probe.clone())
            .read_only_worktree(true);
        for ro in &ctx.ro_binds {
            builder = builder.ro_bind(ro);
        }
        let prepared = builder
            .wrap_cli_spec(inner_spec)
            .map_err(|err| BuildError::DigestFailed(format!("sandbox unavailable: {err}")))?;
        let out = runner
            .run_with_cancel(&prepared.cli_spec, cancel)
            .await
            .map_err(|err| BuildError::DigestFailed(err.to_string()))?;
        drop(prepared);
        Ok(out)
    } else {
        runner
            .run_with_cancel(inner_spec, cancel)
            .await
            .map_err(|err| BuildError::DigestFailed(err.to_string()))
    }
}

/// Computes a deterministic SHA-256 fingerprint of a detached review worktree:
/// - `git rev-parse HEAD`
/// - `git ls-files --stage -z` (staged index modes, blob OIDs, stage, raw path bytes)
/// - `git status --porcelain=v1 -z --untracked-files=all --ignore-submodules=none`
/// - safe symlink-aware file/dir contents (without traversing intermediate symlinks)
/// - nested embedded repo / submodule HEAD + dirty status when present.
pub async fn compute_worktree_fingerprint(
    runner: &CliRunner,
    git_bin: &Path,
    worktree_path: &Path,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<WorktreeFingerprint, BuildError> {
    compute_worktree_fingerprint_inner(runner, git_bin, worktree_path, timeout, None, cancel).await
}

/// Same as [`compute_worktree_fingerprint`], but confines every `git` command
/// (including nested repository probes) inside `coranto-sandbox` with a
/// read-only worktree mount so agent-controlled `.gitattributes` or nested
/// `.git` filter configs cannot write or access anything outside the sandbox.
pub async fn compute_worktree_fingerprint_sandboxed(
    runner: &CliRunner,
    git_bin: &Path,
    wt_root: &Path,
    worktree_path: &Path,
    sandbox_config: &SandboxConfig,
    timeout: Duration,
    cancel: CancellationToken,
) -> Result<WorktreeFingerprint, BuildError> {
    if !worktree_path.is_dir() {
        return Err(BuildError::DigestFailed(format!(
            "worktree directory `{}` does not exist",
            worktree_path.display()
        )));
    }
    let probe_cfg = sandbox_config.clone();
    let probe = tokio::task::spawn_blocking(move || probe_sandbox_cached(&probe_cfg))
        .await
        .map_err(|err| BuildError::DigestFailed(format!("sandbox probe task failed: {err}")))?;
    let ro_binds = resolve_worktree_git_ro_binds(worktree_path);
    let ctx = FingerprintSandboxCtx {
        config: sandbox_config,
        wt_root,
        worktree_path,
        probe,
        ro_binds,
    };
    compute_worktree_fingerprint_inner(runner, git_bin, worktree_path, timeout, Some(&ctx), cancel)
        .await
}

async fn compute_worktree_fingerprint_inner(
    runner: &CliRunner,
    git_bin: &Path,
    worktree_path: &Path,
    timeout: Duration,
    sandbox_ctx: Option<&FingerprintSandboxCtx<'_>>,
    cancel: CancellationToken,
) -> Result<WorktreeFingerprint, BuildError> {
    if !worktree_path.is_dir() {
        return Err(BuildError::DigestFailed(format!(
            "worktree directory `{}` does not exist",
            worktree_path.display()
        )));
    }

    let head_spec = git_spec(git_bin, worktree_path, timeout).args(["rev-parse", "HEAD"]);
    let head_out =
        run_fingerprint_git(runner, &head_spec, sandbox_ctx, cancel.child_token()).await?;
    if !head_out.success() {
        return Err(BuildError::DigestFailed(format!(
            "git rev-parse HEAD failed: {}",
            head_out.stderr_lossy().trim()
        )));
    }
    let head_sha = head_out.stdout_lossy().trim().to_owned();

    let stage_spec = git_spec(git_bin, worktree_path, timeout).args(["ls-files", "--stage", "-z"]);
    let stage_out =
        run_fingerprint_git(runner, &stage_spec, sandbox_ctx, cancel.child_token()).await?;
    if !stage_out.success() {
        return Err(BuildError::DigestFailed(format!(
            "git ls-files --stage failed: {}",
            stage_out.stderr_lossy().trim()
        )));
    }

    let status_spec = git_spec(git_bin, worktree_path, timeout).args([
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ]);
    let status_out =
        run_fingerprint_git(runner, &status_spec, sandbox_ctx, cancel.child_token()).await?;
    if !status_out.success() {
        return Err(BuildError::DigestFailed(format!(
            "git status failed: {}",
            status_out.stderr_lossy().trim()
        )));
    }

    let wt_path = worktree_path.to_path_buf();
    let head_clone = head_sha.clone();
    let stage_bytes = stage_out.stdout;
    let status_bytes = status_out.stdout;
    let cancel_blocking = cancel.clone();
    let (tree_digest, embedded_repos) = tokio::task::spawn_blocking(move || {
        hash_worktree_state(
            &wt_path,
            &head_clone,
            &stage_bytes,
            &status_bytes,
            &cancel_blocking,
        )
    })
    .await
    .map_err(|err| BuildError::DigestFailed(format!("digest task failed: {err}")))??;

    // For any embedded git repo / submodule directory discovered inside the
    // worktree, fold in its own HEAD and dirty status so submodule edits cannot
    // hide behind `kind:dir`.
    if embedded_repos.is_empty() {
        return Ok(WorktreeFingerprint {
            head_sha,
            tree_digest,
        });
    }

    let mut hasher = Sha256::new();
    hasher.update(b"coranto-wt-digest-v2-with-submodules\0");
    update_len_prefixed(&mut hasher, b"base", tree_digest.as_bytes());
    for sub_dir in embedded_repos {
        if cancel.is_cancelled() {
            return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
        }
        let rel_sub = sub_dir.strip_prefix(worktree_path).unwrap_or(&sub_dir);
        update_len_prefixed(&mut hasher, b"submodule", &os_bytes(rel_sub.as_os_str()));

        let sub_head = git_spec(git_bin, &sub_dir, timeout).args(["rev-parse", "HEAD"]);
        let sub_head_out =
            run_fingerprint_git(runner, &sub_head, sandbox_ctx, cancel.child_token())
                .await
                .map_err(|err| {
                    BuildError::DigestFailed(format!(
                        "submodule `{}` git rev-parse HEAD failed: {err}",
                        rel_sub.display()
                    ))
                })?;
        if sub_head_out.success() {
            update_len_prefixed(&mut hasher, b"sub_head", &sub_head_out.stdout);
        } else {
            // An unborn/empty embedded repo exits non-zero from `rev-parse HEAD`;
            // fold its stderr deterministically while still failing closed on
            // cancellation/timeout/spawn errors above.
            update_len_prefixed(&mut hasher, b"sub_head_unborn", &sub_head_out.stderr);
        }

        let sub_stage = git_spec(git_bin, &sub_dir, timeout).args(["ls-files", "--stage", "-z"]);
        let sub_stage_out =
            run_fingerprint_git(runner, &sub_stage, sandbox_ctx, cancel.child_token())
                .await
                .map_err(|err| {
                    BuildError::DigestFailed(format!(
                        "submodule `{}` git ls-files --stage failed: {err}",
                        rel_sub.display()
                    ))
                })?;
        if !sub_stage_out.success() {
            return Err(BuildError::DigestFailed(format!(
                "submodule `{}` git ls-files --stage failed: {}",
                rel_sub.display(),
                sub_stage_out.stderr_lossy().trim()
            )));
        }
        update_len_prefixed(&mut hasher, b"sub_stage", &sub_stage_out.stdout);

        let sub_status = git_spec(git_bin, &sub_dir, timeout).args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]);
        let sub_status_out =
            run_fingerprint_git(runner, &sub_status, sandbox_ctx, cancel.child_token())
                .await
                .map_err(|err| {
                    BuildError::DigestFailed(format!(
                        "submodule `{}` git status failed: {err}",
                        rel_sub.display()
                    ))
                })?;
        if !sub_status_out.success() {
            return Err(BuildError::DigestFailed(format!(
                "submodule `{}` git status failed: {}",
                rel_sub.display(),
                sub_status_out.stderr_lossy().trim()
            )));
        }
        update_len_prefixed(&mut hasher, b"sub_status", &sub_status_out.stdout);
    }

    Ok(WorktreeFingerprint {
        head_sha,
        tree_digest: hex::encode(hasher.finalize()),
    })
}

fn hash_worktree_state(
    worktree_path: &Path,
    head_sha: &str,
    stage_bytes: &[u8],
    status_bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<(String, BTreeSet<PathBuf>), BuildError> {
    let mut hasher = Sha256::new();
    let mut embedded_repos = BTreeSet::new();
    hasher.update(b"coranto-wt-digest-v2\0");
    update_len_prefixed(&mut hasher, b"head", head_sha.as_bytes());
    update_len_prefixed(&mut hasher, b"stage", stage_bytes);
    update_len_prefixed(&mut hasher, b"status", status_bytes);

    let paths = parse_porcelain_z_raw_paths(status_bytes);
    for rel_bytes in paths {
        if cancel.is_cancelled() {
            return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
        }
        if is_excluded_rel_bytes(&rel_bytes) {
            continue;
        }
        update_len_prefixed(&mut hasher, b"path", &rel_bytes);
        let rel_path = PathBuf::from(os_string_from_bytes(&rel_bytes));
        walk_and_hash_relative(
            &mut hasher,
            worktree_path,
            &rel_path,
            &mut embedded_repos,
            cancel,
        )?;
    }

    Ok((hex::encode(hasher.finalize()), embedded_repos))
}

fn update_len_prefixed(hasher: &mut Sha256, label: &[u8], data: &[u8]) {
    hasher.update(label);
    hasher.update(b":");
    hasher.update((data.len() as u64).to_be_bytes());
    hasher.update(b":");
    hasher.update(data);
    hasher.update(b"\0");
}

fn is_excluded_rel_bytes(rel_bytes: &[u8]) -> bool {
    rel_bytes == b".git" || rel_bytes.starts_with(b".git/")
}

#[cfg(unix)]
fn os_string_from_bytes(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).to_os_string()
}

#[cfg(not(unix))]
fn os_string_from_bytes(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(unix)]
fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    s.to_string_lossy().as_bytes().to_vec()
}

/// Walks every path component strictly beneath `worktree_path` using
/// `symlink_metadata`, recording any symlink (leaf or intermediate) by its link
/// target without ever traversing outside the worktree.
fn walk_and_hash_relative(
    hasher: &mut Sha256,
    worktree_path: &Path,
    rel_path: &Path,
    embedded_repos: &mut BTreeSet<PathBuf>,
    cancel: &CancellationToken,
) -> Result<(), BuildError> {
    let mut cursor = worktree_path.to_path_buf();
    let components: Vec<Component<'_>> = rel_path.components().collect();
    for (idx, component) in components.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
        }
        match component {
            Component::Normal(seg) => {
                if *seg == ".git" {
                    return Ok(());
                }
                cursor.push(seg);
            }
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BuildError::DigestFailed(format!(
                    "refusing unsafe relative path `{}` from git status",
                    rel_path.display()
                )));
            }
        }

        let meta = match fs::symlink_metadata(&cursor) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                update_len_prefixed(hasher, b"kind", b"deleted");
                return Ok(());
            }
            Err(err) => return Err(BuildError::Io(err)),
        };

        let is_last = idx + 1 == components.len();
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let label: &[u8] = if is_last {
                b"symlink"
            } else {
                b"intermediate_symlink"
            };
            update_len_prefixed(hasher, b"kind", label);
            update_len_prefixed(hasher, b"symlink_at", &os_bytes(cursor.as_os_str()));
            let target = fs::read_link(&cursor)?;
            update_len_prefixed(hasher, b"target", &os_bytes(target.as_os_str()));
            return Ok(());
        }

        if !is_last {
            if !file_type.is_dir() {
                update_len_prefixed(hasher, b"kind", b"non_dir_parent");
                return Ok(());
            }
            continue;
        }

        if file_type.is_dir() {
            hash_dir_safe(hasher, &cursor, embedded_repos, cancel, 0)?;
            return Ok(());
        }

        if file_type.is_file() {
            hash_regular_file(hasher, &cursor, &meta, cancel)?;
            return Ok(());
        }

        update_len_prefixed(hasher, b"kind", b"other");
        return Ok(());
    }
    Ok(())
}

const MAX_DIR_DEPTH: usize = 32;

fn hash_dir_safe(
    hasher: &mut Sha256,
    dir: &Path,
    embedded_repos: &mut BTreeSet<PathBuf>,
    cancel: &CancellationToken,
    depth: usize,
) -> Result<(), BuildError> {
    if cancel.is_cancelled() {
        return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
    }
    if depth > MAX_DIR_DEPTH {
        update_len_prefixed(hasher, b"kind", b"dir_depth_cap");
        return Ok(());
    }

    update_len_prefixed(hasher, b"kind", b"dir");
    if fs::symlink_metadata(dir.join(".git")).is_ok() {
        embedded_repos.insert(dir.to_path_buf());
    }

    let mut entries: Vec<(Vec<u8>, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        entries.push((os_bytes(&name), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name_bytes, child_path) in entries {
        if cancel.is_cancelled() {
            return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
        }
        update_len_prefixed(hasher, b"entry", &name_bytes);
        let meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                update_len_prefixed(hasher, b"kind", b"deleted");
                continue;
            }
            Err(err) => return Err(BuildError::Io(err)),
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            update_len_prefixed(hasher, b"kind", b"symlink");
            let target = fs::read_link(&child_path)?;
            update_len_prefixed(hasher, b"target", &os_bytes(target.as_os_str()));
        } else if ft.is_dir() {
            hash_dir_safe(hasher, &child_path, embedded_repos, cancel, depth + 1)?;
        } else if ft.is_file() {
            hash_regular_file(hasher, &child_path, &meta, cancel)?;
        } else {
            update_len_prefixed(hasher, b"kind", b"other");
        }
    }
    Ok(())
}

fn hash_regular_file(
    hasher: &mut Sha256,
    path: &Path,
    meta: &fs::Metadata,
    cancel: &CancellationToken,
) -> Result<(), BuildError> {
    let mode = file_mode(meta);
    hasher.update(b"kind:file:");
    hasher.update(mode.to_be_bytes());
    hasher.update(b":");
    hasher.update(meta.len().to_be_bytes());
    hasher.update(b":");

    let mut file = open_regular_nofollow(path)?;
    let mut buf = [0u8; 8192];
    loop {
        if cancel.is_cancelled() {
            return Err(BuildError::DigestFailed("digest cancelled".to_owned()));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    hasher.update(b"\0");
    Ok(())
}

#[cfg(unix)]
fn open_regular_nofollow(path: &Path) -> Result<File, BuildError> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?)
}

#[cfg(not(unix))]
fn open_regular_nofollow(path: &Path) -> Result<File, BuildError> {
    Ok(File::open(path)?)
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(_meta: &fs::Metadata) -> u32 {
    0
}

/// Parses `git status --porcelain=v1 -z` output into a sorted unique set of
/// raw relative path byte vectors (preserving non-UTF-8 paths faithfully and
/// handling rename/copy two-path records).
pub fn parse_porcelain_z_raw_paths(raw: &[u8]) -> BTreeSet<Vec<u8>> {
    let mut paths = BTreeSet::new();
    let mut iter = raw.split(|&b| b == 0).filter(|part| !part.is_empty());
    while let Some(record) = iter.next() {
        if record.len() < 4 {
            continue;
        }
        let x = record[0];
        let y = record[1];
        let first_path = record[3..].to_vec();
        if !first_path.is_empty() {
            paths.insert(first_path);
        }
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            if let Some(orig) = iter.next() {
                if !orig.is_empty() {
                    paths.insert(orig.to_vec());
                }
            }
        }
    }
    paths
}

/// UTF-8 lossy convenience wrapper over [`parse_porcelain_z_raw_paths`].
pub fn parse_porcelain_z_paths(raw: &[u8]) -> BTreeSet<String> {
    parse_porcelain_z_raw_paths(raw)
        .into_iter()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}
