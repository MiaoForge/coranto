use std::ffi::OsString;
use std::path::{Path, PathBuf};

use coranto_cli::CliSpec;

use crate::env::SanitizedEnv;
use crate::paths::{SensitivePaths, ValidatedSandboxPaths};

/// Result of probing a Bubblewrap (`bwrap`) executable for usability.
#[derive(Debug, Clone)]
pub struct BwrapProbe {
    pub available: bool,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub error: Option<String>,
    pub remediation: Vec<String>,
}

/// Probes whether `bwrap_bin` exists and can create a basic read-only mount + PID namespace.
#[cfg(target_os = "linux")]
pub fn probe_bwrap(bwrap_bin: &Path) -> BwrapProbe {
    use crate::run_bounded;
    use std::process::Command;
    use std::time::Duration;

    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

    let mut version_cmd = Command::new(bwrap_bin);
    version_cmd.arg("--version");
    let version = match run_bounded(version_cmd, PROBE_TIMEOUT) {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                format!("exit status {}", out.status)
            } else {
                stderr
            };
            return BwrapProbe {
                available: false,
                path: Some(bwrap_bin.to_path_buf()),
                version: None,
                error: Some(format!(
                    "`{}` --version failed: {detail}",
                    bwrap_bin.display()
                )),
                remediation: bwrap_remediation(&detail),
            };
        }
        Err(err) => {
            return BwrapProbe {
                available: false,
                path: Some(bwrap_bin.to_path_buf()),
                version: None,
                error: Some(format!(
                    "`{}` is not executable: {err}",
                    bwrap_bin.display()
                )),
                remediation: bwrap_remediation(&err),
            };
        }
    };

    let probe_true = if Path::new("/bin/true").exists() {
        "/bin/true"
    } else if Path::new("/usr/bin/true").exists() {
        "/usr/bin/true"
    } else {
        "true"
    };

    let mut check_cmd = Command::new(bwrap_bin);
    check_cmd.args([
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--new-session",
        "--tmpfs",
        "/tmp",
        "--die-with-parent",
        "--",
        probe_true,
    ]);

    match run_bounded(check_cmd, PROBE_TIMEOUT) {
        Ok(out) if out.status.success() => BwrapProbe {
            available: true,
            path: Some(bwrap_bin.to_path_buf()),
            version,
            error: None,
            remediation: Vec::new(),
        },
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                format!("exit status {}", out.status)
            } else {
                stderr
            };
            BwrapProbe {
                available: false,
                path: Some(bwrap_bin.to_path_buf()),
                version,
                error: Some(format!(
                    "`{}` functional probe failed: {detail}",
                    bwrap_bin.display()
                )),
                remediation: bwrap_remediation(&detail),
            }
        }
        Err(err) => BwrapProbe {
            available: false,
            path: Some(bwrap_bin.to_path_buf()),
            version,
            error: Some(format!(
                "`{}` functional probe failed: {err}",
                bwrap_bin.display()
            )),
            remediation: bwrap_remediation(&err),
        },
    }
}

#[cfg(not(target_os = "linux"))]
pub fn probe_bwrap(bwrap_bin: &Path) -> BwrapProbe {
    BwrapProbe {
        available: false,
        path: Some(bwrap_bin.to_path_buf()),
        version: None,
        error: Some("bubblewrap sandboxing is only supported on Linux".to_owned()),
        remediation: vec![
            "Run Coranto on Linux with bubblewrap (`bwrap`) or Landlock enabled.".to_owned(),
        ],
    }
}

#[cfg(target_os = "linux")]
fn bwrap_remediation(detail: &str) -> Vec<String> {
    let lower = detail.to_ascii_lowercase();
    let mut hints = Vec::new();
    if lower.contains("no such file") || lower.contains("not found") {
        hints.push(
            "Install bubblewrap (e.g., `apt install bubblewrap`, `pacman -S bubblewrap`, or `dnf install bubblewrap`)."
                .to_owned(),
        );
    }
    if lower.contains("operation not permitted")
        || lower.contains("permission denied")
        || lower.contains("uid map")
        || lower.contains("apparmor")
        || lower.contains("namespace")
    {
        hints.push(
            "Enable unprivileged user namespaces (e.g., `sysctl -w kernel.unprivileged_userns_clone=1`) or configure an AppArmor profile permitting `bwrap`."
                .to_owned(),
        );
    }
    if hints.is_empty() {
        hints.push(
            "Ensure `bwrap` is installed and permitted to create user, mount, and PID namespaces."
                .to_owned(),
        );
    }
    hints
}

/// Read-only overlay mount mapping `src` onto a tmpfs rooted at `dst` inside
/// `bwrap`, while keeping each directory in `preserved_dirs` bound read-only
/// from its original path even when it does not exist inside `src`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoOverlayBind {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub preserved_dirs: Vec<PathBuf>,
    pub excluded_names: Vec<String>,
}

/// Inputs required to construct a Bubblewrap (`bwrap`) [`CliSpec`].
#[derive(Debug, Clone, Copy)]
pub struct BwrapInvocation<'a> {
    pub bwrap_bin: &'a Path,
    pub paths: &'a ValidatedSandboxPaths,
    pub sensitive: &'a SensitivePaths,
    pub mask_file: Option<&'a Path>,
    pub sanitized_env: &'a SanitizedEnv,
    pub unshare_net: bool,
    pub read_only_worktree: bool,
    pub minimal_ro_root: bool,
    pub worktree_excluded_names: &'a [String],
    pub build_layout: bool,
    pub read_only_dirs: &'a [PathBuf],
    pub extra_ro_binds: &'a [PathBuf],
    pub extra_ro_bind_maps: &'a [(PathBuf, PathBuf)],
    pub extra_ro_overlays: &'a [RoOverlayBind],
    pub program: &'a OsString,
    pub args: &'a [OsString],
}

fn emit_ro_overlay_tree(
    args: &mut Vec<OsString>,
    src_dir: &Path,
    dst_dir: &Path,
    preserved_dirs: &[PathBuf],
    excluded_top_level: &[String],
    is_top_level: bool,
) {
    let Ok(read_dir) = std::fs::read_dir(src_dir) else {
        return;
    };
    let mut entries: Vec<(OsString, PathBuf, std::fs::FileType)> = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // Skip symlinks and special files (FIFOs, sockets, devices).
        if !(file_type.is_dir() || file_type.is_file()) {
            continue;
        }
        let name = entry.file_name();
        if is_top_level
            && name
                .to_str()
                .is_some_and(|s| excluded_top_level.iter().any(|ex| ex == s))
        {
            continue;
        }
        entries.push((name, entry.path(), file_type));
    }
    // Sort for deterministic bwrap argv ordering across filesystems.
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, entry_src, file_type) in entries {
        let entry_dst = dst_dir.join(&name);
        if preserved_dirs.iter().any(|p| p == &entry_dst) {
            continue;
        }
        let is_ancestor = preserved_dirs
            .iter()
            .any(|p| p.starts_with(&entry_dst) && p != &entry_dst);
        if is_ancestor {
            if file_type.is_dir() {
                emit_ro_overlay_tree(
                    args,
                    &entry_src,
                    &entry_dst,
                    preserved_dirs,
                    excluded_top_level,
                    false,
                );
            }
            // If a regular file collides with a preserved directory's ancestor,
            // omit it so the preserved directory can mount cleanly.
            continue;
        }
        args.extend([
            OsString::from("--ro-bind"),
            entry_src.into_os_string(),
            entry_dst.into_os_string(),
        ]);
    }
}

/// Builds a [`CliSpec`] wrapping `inv.program` and `inv.args` inside a `bwrap`
/// mount, PID, IPC, and UTS namespace with strict read-only root, read-write
/// access only to `inv.paths.worktree_dir` (unless `read_only_worktree` is set)
/// and `inv.paths.temp_dir`, masked credential paths, and physically stripped
/// environment variables.
pub fn build_bwrap_cli_spec(inv: &BwrapInvocation<'_>) -> CliSpec {
    let BwrapInvocation {
        bwrap_bin,
        paths,
        sensitive,
        mask_file,
        sanitized_env,
        unshare_net,
        read_only_worktree,
        minimal_ro_root,
        worktree_excluded_names,
        read_only_dirs,
        extra_ro_binds,
        extra_ro_bind_maps,
        extra_ro_overlays,
        build_layout,
        program,
        args,
    } = *inv;
    let mut spec = CliSpec::new(bwrap_bin.as_os_str());
    spec.env_clear = true;
    for (k, v) in sanitized_env.vars() {
        spec.env_set.insert(k.clone(), v.clone());
    }
    spec.cwd = Some(paths.cwd.clone());

    let mut mounted_system_roots: Vec<PathBuf> = Vec::new();
    if minimal_ro_root {
        for raw in crate::MINIMAL_SYSTEM_RO_PATHS {
            let p = Path::new(raw);
            let Ok(meta) = std::fs::symlink_metadata(p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                if let Ok(target) = std::fs::read_link(p) {
                    spec.args.extend([
                        OsString::from("--symlink"),
                        target.into_os_string(),
                        OsString::from(*raw),
                    ]);
                    mounted_system_roots.push(p.to_path_buf());
                }
            } else if meta.file_type().is_dir() || meta.file_type().is_file() {
                spec.args.extend([
                    OsString::from("--ro-bind"),
                    OsString::from(*raw),
                    OsString::from(*raw),
                ]);
                mounted_system_roots.push(p.to_path_buf());
            }
        }
        spec.args.extend([
            OsString::from("--dev"),
            OsString::from("/dev"),
            OsString::from("--proc"),
            OsString::from("/proc"),
            OsString::from("--unshare-pid"),
            OsString::from("--unshare-ipc"),
            OsString::from("--unshare-uts"),
            OsString::from("--new-session"),
            OsString::from("--die-with-parent"),
        ]);
    } else {
        spec.args.extend([
            OsString::from("--ro-bind"),
            OsString::from("/"),
            OsString::from("/"),
            OsString::from("--dev"),
            OsString::from("/dev"),
            OsString::from("--proc"),
            OsString::from("/proc"),
            OsString::from("--unshare-pid"),
            OsString::from("--unshare-ipc"),
            OsString::from("--unshare-uts"),
            OsString::from("--new-session"),
            OsString::from("--die-with-parent"),
        ]);
    }

    if unshare_net {
        spec.args.push(OsString::from("--unshare-net"));
    }

    // Track masked dirs so we never mount redundant masks inside a read-only tmpfs.
    let mut masked_dirs: Vec<PathBuf> = Vec::new();
    let mut deferred_remount_ro: Vec<PathBuf> = Vec::new();

    // Always hide host `/tmp` (prevents connecting to host AF_UNIX sockets such
    // as `/tmp/ssh-*`, `/tmp/.X11-unix`, etc.) and keep `/tmp` itself read-only
    // so only `paths.temp_dir` (and `paths.worktree_dir`) are writable.
    let tmp_root = Path::new("/tmp");
    if tmp_root.is_dir() {
        let canon_tmp = std::fs::canonicalize(tmp_root).unwrap_or_else(|_| tmp_root.to_path_buf());
        let contains_bound = build_layout
            || paths.worktree_dir.starts_with(&canon_tmp)
            || paths.temp_dir.starts_with(&canon_tmp)
            || read_only_dirs.iter().any(|d| d.starts_with(&canon_tmp))
            || extra_ro_binds.iter().any(|r| r.starts_with(&canon_tmp))
            || extra_ro_bind_maps
                .iter()
                .any(|(_, dst)| dst.starts_with(&canon_tmp))
            || extra_ro_overlays
                .iter()
                .any(|o| o.dst.starts_with(&canon_tmp));
        spec.args.extend([
            OsString::from("--tmpfs"),
            canon_tmp.as_os_str().to_os_string(),
        ]);
        if contains_bound {
            deferred_remount_ro.push(canon_tmp.clone());
        } else {
            spec.args.extend([
                OsString::from("--remount-ro"),
                canon_tmp.as_os_str().to_os_string(),
            ]);
        }
        masked_dirs.push(canon_tmp);
    }

    let is_exposed_in_minimal_root = |target: &Path| -> bool {
        mounted_system_roots.iter().any(|r| target.starts_with(r))
            || target.starts_with(&paths.worktree_dir)
            || target.starts_with(&paths.temp_dir)
            || read_only_dirs.iter().any(|d| target.starts_with(d))
            || extra_ro_binds.iter().any(|d| target.starts_with(d))
            || extra_ro_bind_maps
                .iter()
                .any(|(_, d)| target.starts_with(d))
            || extra_ro_overlays.iter().any(|o| target.starts_with(&o.dst))
    };

    for dir in &sensitive.dirs {
        if minimal_ro_root && !is_exposed_in_minimal_root(dir) {
            continue;
        }
        if masked_dirs.iter().any(|m| dir.starts_with(m)) {
            continue;
        }
        // Defensive guard: never mask an ancestor of the allowed RW dirs.
        if paths.worktree_dir.starts_with(dir) || paths.temp_dir.starts_with(dir) {
            continue;
        }
        spec.args.extend([
            OsString::from("--tmpfs"),
            dir.as_os_str().to_os_string(),
            OsString::from("--remount-ro"),
            dir.as_os_str().to_os_string(),
        ]);
        masked_dirs.push(dir.clone());
    }

    // Mask every Coranto state directory (default `~/.coranto` plus any explicit
    // `coranto_home`). When `worktree_dir` lives inside one, defer `--remount-ro`
    // until after the item worktree is bound back on top so `coranto.db` and
    // sibling worktrees remain hidden and non-writable.
    for coranto in &sensitive.coranto_homes {
        if minimal_ro_root && !is_exposed_in_minimal_root(coranto) {
            continue;
        }
        if masked_dirs.iter().any(|m| coranto.starts_with(m)) {
            continue;
        }
        let contains_rw =
            paths.worktree_dir.starts_with(coranto) || paths.temp_dir.starts_with(coranto);
        spec.args.extend([
            OsString::from("--tmpfs"),
            coranto.as_os_str().to_os_string(),
        ]);
        if contains_rw {
            deferred_remount_ro.push(coranto.clone());
        } else {
            spec.args.extend([
                OsString::from("--remount-ro"),
                coranto.as_os_str().to_os_string(),
            ]);
        }
        masked_dirs.push(coranto.clone());
    }

    // Grant access to the validated item worktree (read-only and optionally
    // filtered when requested) and read-write strictly to the isolated temp dir.
    if read_only_worktree && (!worktree_excluded_names.is_empty() || minimal_ro_root) {
        spec.args.extend([
            OsString::from("--tmpfs"),
            paths.worktree_dir.as_os_str().to_os_string(),
        ]);
        emit_ro_overlay_tree(
            &mut spec.args,
            &paths.worktree_dir,
            &paths.worktree_dir,
            &[],
            worktree_excluded_names,
            true,
        );
        deferred_remount_ro.push(paths.worktree_dir.clone());
    } else {
        let wt_bind_flag = if read_only_worktree {
            "--ro-bind"
        } else {
            "--bind"
        };
        spec.args.extend([
            OsString::from(wt_bind_flag),
            paths.worktree_dir.as_os_str().to_os_string(),
            paths.worktree_dir.as_os_str().to_os_string(),
        ]);
    }

    if read_only_worktree || !paths.temp_dir.starts_with(&paths.worktree_dir) {
        spec.args.extend([
            OsString::from("--bind"),
            paths.temp_dir.as_os_str().to_os_string(),
            paths.temp_dir.as_os_str().to_os_string(),
        ]);
    }

    // Bind caller-requested read-only directories (including trusted gitdir/commondir
    // when a repo lives under `/tmp` which is hidden by `--tmpfs /tmp`) AFTER writable
    // binds so even overlapping paths stay strictly read-only, and BEFORE deferred
    // remount-ro and credential file masks so bwrap can create mountpoints without
    // unmasking sensitive files.
    for ro_dir in read_only_dirs.iter().chain(extra_ro_binds.iter()) {
        spec.args.extend([
            OsString::from("--ro-bind"),
            ro_dir.as_os_str().to_os_string(),
            ro_dir.as_os_str().to_os_string(),
        ]);
    }

    for (src, dst) in extra_ro_bind_maps {
        spec.args.extend([
            OsString::from("--ro-bind"),
            src.as_os_str().to_os_string(),
            dst.as_os_str().to_os_string(),
        ]);
    }

    for overlay in extra_ro_overlays {
        spec.args.extend([
            OsString::from("--tmpfs"),
            overlay.dst.as_os_str().to_os_string(),
        ]);
        emit_ro_overlay_tree(
            &mut spec.args,
            &overlay.src,
            &overlay.dst,
            &overlay.preserved_dirs,
            &overlay.excluded_names,
            true,
        );
        for preserved in &overlay.preserved_dirs {
            spec.args.extend([
                OsString::from("--ro-bind"),
                preserved.as_os_str().to_os_string(),
                preserved.as_os_str().to_os_string(),
            ]);
        }
        deferred_remount_ro.push(overlay.dst.clone());
    }

    if build_layout {
        spec.args.extend([
            OsString::from("--ro-bind"),
            paths.worktree_dir.as_os_str().to_owned(),
            OsString::from("/tmp/coranto-src"),
            OsString::from("--bind"),
            paths.temp_dir.as_os_str().to_owned(),
            OsString::from("/tmp/coranto-out"),
        ]);
    }
    for container in &deferred_remount_ro {
        spec.args.extend([
            OsString::from("--remount-ro"),
            container.as_os_str().to_os_string(),
        ]);
    }

    // Defense-in-depth: apply credential file masks AFTER RW/RO binds so no bind
    // can ever unmask a sensitive file (paths.rs also rejects any overlap).
    let file_mask_source = mask_file.unwrap_or_else(|| Path::new("/dev/null"));
    for file in &sensitive.files {
        if minimal_ro_root && !is_exposed_in_minimal_root(file) {
            continue;
        }
        if masked_dirs.iter().any(|dir| file.starts_with(dir)) {
            continue;
        }
        spec.args.extend([
            OsString::from("--ro-bind"),
            file_mask_source.as_os_str().to_os_string(),
            file.as_os_str().to_os_string(),
        ]);
    }

    spec.args.extend([
        OsString::from("--chdir"),
        if build_layout {
            OsString::from("/tmp/coranto-src")
        } else {
            paths.cwd.as_os_str().to_os_string()
        },
    ]);

    spec.args.push(OsString::from("--"));
    spec.args.push(program.clone());
    spec.args.extend(args.iter().cloned());

    spec
}
