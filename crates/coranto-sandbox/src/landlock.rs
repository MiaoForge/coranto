use std::ffi::OsString;
use std::path::{Path, PathBuf};

use coranto_cli::CliSpec;

use crate::env::SanitizedEnv;
use crate::paths::ValidatedSandboxPaths;
use crate::SandboxError;

/// Minimum Landlock ABI version required for complete write confinement.
///
/// ABI v3 (Linux 6.2+) introduced `LANDLOCK_ACCESS_FS_TRUNCATE`. Earlier ABIs
/// cannot block truncating existing host files outside the worktree, so they
/// fail closed instead of reporting `enforced: true`.
pub const MIN_SUPPORTED_LANDLOCK_ABI: u32 = 3;

/// Validates that a detected Landlock kernel ABI meets [`MIN_SUPPORTED_LANDLOCK_ABI`].
#[cfg(any(target_os = "linux", test))]
pub(crate) fn validate_abi_supported(abi: u32) -> Result<u32, String> {
    if abi < MIN_SUPPORTED_LANDLOCK_ABI {
        return Err(format!(
            "Landlock ABI v{abi} is unsupported: ABI v{MIN_SUPPORTED_LANDLOCK_ABI}+ (Linux 6.2+) is required to enforce LANDLOCK_ACCESS_FS_TRUNCATE"
        ));
    }
    Ok(abi)
}

/// Result of probing Linux kernel Landlock support and helper binary readiness.
#[derive(Debug, Clone)]
pub struct LandlockProbe {
    pub available: bool,
    pub abi_version: Option<u32>,
    pub helper_bin: Option<PathBuf>,
    pub error: Option<String>,
    pub remediation: Vec<String>,
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::ffi::CString;
    use std::mem::size_of;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Path;

    use crate::SandboxError;

    // Linux UAPI Landlock constants (stable across ABI v1–v12+).
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

    // ABI v1 access rights
    const LANDLOCK_ACCESS_FS_EXECUTE: u64 = 1 << 0;
    const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
    const LANDLOCK_ACCESS_FS_READ_FILE: u64 = 1 << 2;
    const LANDLOCK_ACCESS_FS_READ_DIR: u64 = 1 << 3;
    const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
    const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
    const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
    const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
    const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
    const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
    const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
    const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
    const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
    // ABI v2 access rights
    const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
    // ABI v3 access rights
    const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

    const ABI_V1_ALL: u64 = LANDLOCK_ACCESS_FS_EXECUTE
        | LANDLOCK_ACCESS_FS_WRITE_FILE
        | LANDLOCK_ACCESS_FS_READ_FILE
        | LANDLOCK_ACCESS_FS_READ_DIR
        | LANDLOCK_ACCESS_FS_REMOVE_DIR
        | LANDLOCK_ACCESS_FS_REMOVE_FILE
        | LANDLOCK_ACCESS_FS_MAKE_CHAR
        | LANDLOCK_ACCESS_FS_MAKE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_REG
        | LANDLOCK_ACCESS_FS_MAKE_SOCK
        | LANDLOCK_ACCESS_FS_MAKE_FIFO
        | LANDLOCK_ACCESS_FS_MAKE_BLOCK
        | LANDLOCK_ACCESS_FS_MAKE_SYM;

    const READ_ONLY_DIR_ACCESS: u64 =
        LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR;
    const READ_ONLY_FILE_ACCESS: u64 = LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE;

    const CHAR_DEV_RW_ACCESS: u64 = LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_WRITE_FILE;

    // Intentionally cap handled FS rights at ABI v3 (`TRUNCATE`) so write
    // confinement never breaks PTY/terminal ioctls introduced in ABI v5 (`IOCTL_DEV`).
    fn handled_fs_access_for_abi(abi: u32) -> u64 {
        let mut mask = ABI_V1_ALL;
        if abi >= 2 {
            mask |= LANDLOCK_ACCESS_FS_REFER;
        }
        if abi >= 3 {
            mask |= LANDLOCK_ACCESS_FS_TRUNCATE;
        }
        mask
    }

    #[repr(C)]
    struct LandlockRulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct LandlockPathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    pub fn probe_kernel_abi() -> Result<u32, String> {
        // SAFETY: Passing NULL attr and size 0 with LANDLOCK_CREATE_RULESET_VERSION
        // queries the kernel's supported Landlock ABI without modifying process state.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                std::ptr::null::<libc::c_void>(),
                0usize,
                LANDLOCK_CREATE_RULESET_VERSION,
            )
        };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("landlock_create_ruleset(VERSION) failed: {err}"));
        }
        u32::try_from(rc)
            .ok()
            .filter(|&v| v >= 1)
            .ok_or_else(|| format!("unexpected Landlock ABI version {rc}"))
    }

    fn open_path_fd(path: &Path, is_dir: bool) -> Result<OwnedFd, SandboxError> {
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            SandboxError::Landlock(format!("path contains NUL byte: {}", path.display()))
        })?;
        // Always pass `O_NOFOLLOW | O_CLOEXEC` to defeat symlink TOCTOU swaps;
        // add `O_DIRECTORY` for directory rules (`worktree_dir`, `temp_dir`, `/`).
        let mut flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        if is_dir {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: `c_path` is a valid NUL-terminated string; `flags` opens a path
        // descriptor solely for Landlock rule registration without following symlinks.
        let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
        if fd < 0 {
            return Err(SandboxError::Landlock(format!(
                "failed to open `{}` for Landlock rule: {}",
                path.display(),
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: `fd` is a valid newly opened unique file descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn add_path_rule(
        ruleset_fd: &OwnedFd,
        path: &Path,
        allowed_access: u64,
        is_dir: bool,
    ) -> Result<(), SandboxError> {
        let target_fd = open_path_fd(path, is_dir)?;
        let rule = LandlockPathBeneathAttr {
            allowed_access,
            parent_fd: target_fd.as_raw_fd(),
        };
        // SAFETY: `ruleset_fd` and `target_fd` are live open descriptors, and `rule`
        // points to a valid packed `landlock_path_beneath_attr` for the duration of the syscall.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset_fd.as_raw_fd(),
                LANDLOCK_RULE_PATH_BENEATH,
                (&raw const rule).cast::<libc::c_void>(),
                0u32,
            )
        };
        if rc < 0 {
            return Err(SandboxError::Landlock(format!(
                "landlock_add_rule failed for `{}`: {}",
                path.display(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    /// Enters a private unprivileged user + mount namespace (`CLONE_NEWUSER | CLONE_NEWNS`,
    /// plus `CLONE_NEWNET` when `unshare_net` is set) where every existing mountpoint
    /// is remounted read-only except dedicated RW bind mounts at `temp_dir` and
    /// (unless `read_only_worktree` is set) `worktree_dir`, then applies Landlock
    /// ABI v3+ as defense-in-depth.
    ///
    /// This blocks writes, truncates, `chmod`, `chown`, and `xattr` mutations on
    /// host paths outside writable targets with `EROFS`, while preserving
    /// `chmod +x` and normal workflows inside writable targets.
    pub fn apply_landlock_policy_with_options(
        worktree_dir: &Path,
        temp_dir: &Path,
        read_only_worktree: bool,
        unshare_net: bool,
    ) -> Result<u32, SandboxError> {
        apply_landlock_policy_full(
            worktree_dir,
            temp_dir,
            read_only_worktree,
            unshare_net,
            false,
            &[],
            &[],
        )
    }

    pub fn apply_landlock_policy_full(
        worktree_dir: &Path,
        temp_dir: &Path,
        read_only_worktree: bool,
        unshare_net: bool,
        minimal_ro_root: bool,
        extra_ro_dirs: &[std::path::PathBuf],
        wt_excluded_names: &[String],
    ) -> Result<u32, SandboxError> {
        let abi = probe_kernel_abi()
            .and_then(crate::landlock::validate_abi_supported)
            .map_err(SandboxError::Landlock)?;

        // Establish the read-only mount namespace (and optional netns) FIRST so
        // host paths outside writable targets reject `chmod`, `chown`, and `xattr`
        // with `EROFS`, and `unshare_net` fails closed if `CLONE_NEWNET` is denied.
        mount_ns::isolate_readonly_except(worktree_dir, temp_dir, read_only_worktree, unshare_net)
            .map_err(SandboxError::Landlock)?;

        let handled_fs = handled_fs_access_for_abi(abi);

        let attr = LandlockRulesetAttr {
            handled_access_fs: handled_fs,
        };

        // SAFETY: `attr` is a valid `landlock_ruleset_attr` matching the syscall size parameter.
        let ruleset_raw = unsafe {
            libc::syscall(
                libc::SYS_landlock_create_ruleset,
                (&raw const attr).cast::<libc::c_void>(),
                size_of::<LandlockRulesetAttr>(),
                0u32,
            )
        };
        if ruleset_raw < 0 {
            return Err(SandboxError::Landlock(format!(
                "landlock_create_ruleset failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let ruleset_fd_num = i32::try_from(ruleset_raw).map_err(|_| {
            SandboxError::Landlock(format!("invalid ruleset fd returned: {ruleset_raw}"))
        })?;
        // SAFETY: `ruleset_fd_num` is a valid newly created ruleset file descriptor.
        let ruleset_fd = unsafe { OwnedFd::from_raw_fd(ruleset_fd_num) };

        if minimal_ro_root || !wt_excluded_names.is_empty() {
            let mut seen = std::collections::HashSet::new();
            let mut grant_ro = |target: &Path| -> Result<(), SandboxError> {
                let Ok(canon) = std::fs::canonicalize(target) else {
                    return Ok(());
                };
                if !seen.insert(canon.clone()) {
                    return Ok(());
                }
                let Ok(meta) = std::fs::symlink_metadata(&canon) else {
                    return Ok(());
                };
                if meta.file_type().is_dir() {
                    add_path_rule(&ruleset_fd, &canon, READ_ONLY_DIR_ACCESS, true)?;
                } else if meta.file_type().is_file() {
                    add_path_rule(&ruleset_fd, &canon, READ_ONLY_FILE_ACCESS, false)?;
                }
                Ok(())
            };
            for raw in crate::MINIMAL_SYSTEM_RO_PATHS {
                grant_ro(Path::new(raw))?;
            }
            for dir in extra_ro_dirs {
                grant_ro(dir)?;
            }
            if read_only_worktree {
                for (entry_path, _) in
                    crate::allowed_top_level_entries(worktree_dir, wt_excluded_names)
                {
                    grant_ro(&entry_path)?;
                }
            }
        } else {
            // Base read-only + execute policy for the entire filesystem.
            add_path_rule(&ruleset_fd, Path::new("/"), READ_ONLY_DIR_ACCESS, true)?;
        }

        // Allow writing to standard sink/terminal character devices without
        // granting write access to any other path under `/dev`.
        for dev in ["/dev/null", "/dev/zero", "/dev/full", "/dev/tty"] {
            let p = Path::new(dev);
            if p.exists() {
                // Non-directory paths may only receive file-level rights (`READ_FILE | WRITE_FILE`).
                add_path_rule(&ruleset_fd, p, CHAR_DEV_RW_ACCESS, false)?;
            }
        }

        // Grant full read-write strictly inside writable targets.
        if !read_only_worktree {
            add_path_rule(&ruleset_fd, worktree_dir, handled_fs, true)?;
        }
        if read_only_worktree || !temp_dir.starts_with(worktree_dir) {
            add_path_rule(&ruleset_fd, temp_dir, handled_fs, true)?;
        }

        // SAFETY: `PR_SET_NO_NEW_PRIVS` with arg2 = 1 takes no pointers and is
        // required by the kernel before calling `landlock_restrict_self`.
        let nnp = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
        if nnp != 0 {
            return Err(SandboxError::Landlock(format!(
                "prctl(PR_SET_NO_NEW_PRIVS) failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        // SAFETY: `ruleset_fd` is a valid ruleset descriptor and `no_new_privs` is enabled.
        let restrict = unsafe {
            libc::syscall(
                libc::SYS_landlock_restrict_self,
                ruleset_fd.as_raw_fd(),
                0u32,
            )
        };
        if restrict < 0 {
            return Err(SandboxError::Landlock(format!(
                "landlock_restrict_self failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        Ok(abi)
    }

    /// Probes Landlock ABI >= v3 and unprivileged `CLONE_NEWUSER | CLONE_NEWNS`
    /// (plus `CLONE_NEWNET` when `unshare_net` is set) read-only remount support.
    /// Must only be called from a single-threaded helper process (e.g.
    /// `coranto-landlock-exec --probe`) because it mutates the calling process's
    /// namespaces.
    pub fn probe_mount_ns_in_helper_with_options(unshare_net: bool) -> Result<u32, SandboxError> {
        let abi = probe_kernel_abi()
            .and_then(crate::landlock::validate_abi_supported)
            .map_err(SandboxError::Landlock)?;
        mount_ns::probe_readonly_mount_ns(unshare_net).map_err(SandboxError::Landlock)?;
        Ok(abi)
    }

    #[cfg(test)]
    pub(crate) fn test_remount_all_readonly_except<F>(
        mounts: &std::collections::BTreeMap<std::path::PathBuf, u64>,
        exempt: &[&Path],
        do_remount: F,
    ) -> Result<(), String>
    where
        F: FnMut(&Path, u64) -> Result<(), String>,
    {
        mount_ns::remount_all_readonly_except(mounts, exempt, do_remount)
    }

    mod mount_ns {
        use std::collections::BTreeMap;
        use std::ffi::CString;
        use std::fs;
        use std::io;
        use std::os::unix::ffi::OsStrExt;
        use std::path::{Path, PathBuf};

        fn enter_user_and_mount_ns(unshare_net: bool) -> Result<(), String> {
            // SAFETY: `getuid`/`getgid` have no preconditions and always succeed.
            let uid = unsafe { libc::getuid() };
            let gid = unsafe { libc::getgid() };

            let mut flags = libc::CLONE_NEWUSER | libc::CLONE_NEWNS;
            if unshare_net {
                flags |= libc::CLONE_NEWNET;
            }
            // SAFETY: Called from a single-threaded helper process prior to exec.
            let rc = unsafe { libc::unshare(flags) };
            if rc != 0 {
                let ns_desc = if unshare_net {
                    "CLONE_NEWUSER | CLONE_NEWNS | CLONE_NEWNET"
                } else {
                    "CLONE_NEWUSER | CLONE_NEWNS"
                };
                return Err(format!(
                    "unshare({ns_desc}) failed: {}",
                    io::Error::last_os_error()
                ));
            }

            // Writing "deny" to setgroups is required before writing gid_map in
            // unprivileged user namespaces on Linux 3.19+.
            if let Err(err) = fs::write("/proc/self/setgroups", "deny") {
                if err.kind() != io::ErrorKind::NotFound {
                    return Err(format!("failed to write /proc/self/setgroups: {err}"));
                }
            }
            fs::write("/proc/self/uid_map", format!("{uid} {uid} 1\n"))
                .map_err(|err| format!("failed to write /proc/self/uid_map: {err}"))?;
            fs::write("/proc/self/gid_map", format!("{gid} {gid} 1\n"))
                .map_err(|err| format!("failed to write /proc/self/gid_map: {err}"))?;

            let root = c"/";
            // SAFETY: `root` is a valid NUL-terminated static C string.
            let priv_rc = unsafe {
                libc::mount(
                    std::ptr::null(),
                    root.as_ptr(),
                    std::ptr::null(),
                    libc::MS_REC | libc::MS_PRIVATE,
                    std::ptr::null(),
                )
            };
            if priv_rc != 0 {
                return Err(format!(
                    "mount(/, MS_REC | MS_PRIVATE) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        fn unescape_mountinfo_path(raw: &str) -> PathBuf {
            let bytes = raw.as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 3 < bytes.len() {
                    if let Ok(oct) = std::str::from_utf8(&bytes[i + 1..i + 4]) {
                        if let Ok(val) = u8::from_str_radix(oct, 8) {
                            out.push(val);
                            i += 4;
                            continue;
                        }
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_vec(out))
        }

        fn parse_mount_flags(options: &str) -> u64 {
            let mut flags = 0u64;
            for opt in options.split(',') {
                match opt {
                    "ro" => flags |= libc::MS_RDONLY,
                    "nosuid" => flags |= libc::MS_NOSUID,
                    "nodev" => flags |= libc::MS_NODEV,
                    "noexec" => flags |= libc::MS_NOEXEC,
                    "noatime" => flags |= libc::MS_NOATIME,
                    "nodiratime" => flags |= libc::MS_NODIRATIME,
                    "relatime" => flags |= libc::MS_RELATIME,
                    "strictatime" => flags |= libc::MS_STRICTATIME,
                    "sync" => flags |= libc::MS_SYNCHRONOUS,
                    "dirsync" => flags |= libc::MS_DIRSYNC,
                    _ => {}
                }
            }
            flags
        }

        /// Reads `/proc/self/mountinfo`, keeping the last (topmost visible) entry
        /// for each mountpoint so stacked lower mounts (e.g., `autofs` under
        /// `binfmt_misc`) never supply stale locked flags during remount.
        fn read_top_mounts() -> Result<BTreeMap<PathBuf, u64>, String> {
            let text = fs::read_to_string("/proc/self/mountinfo")
                .map_err(|err| format!("failed to read /proc/self/mountinfo: {err}"))?;
            let mut mounts = BTreeMap::new();
            for line in text.lines() {
                let mut fields = line.split_whitespace();
                let (Some(mp_raw), Some(opts)) = (fields.nth(4), fields.next()) else {
                    continue;
                };
                mounts.insert(unescape_mountinfo_path(mp_raw), parse_mount_flags(opts));
            }
            Ok(mounts)
        }

        fn bind_self(path: &Path) -> Result<(), String> {
            let c_path = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| format!("path contains NUL byte: {}", path.display()))?;
            // SAFETY: `c_path` is a valid NUL-terminated path; `MS_BIND` creates an
            // independent writable mount entry owned by the new user namespace.
            let rc = unsafe {
                libc::mount(
                    c_path.as_ptr(),
                    c_path.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND,
                    std::ptr::null(),
                )
            };
            if rc != 0 {
                return Err(format!(
                    "mount(MS_BIND) failed for `{}`: {}",
                    path.display(),
                    io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        fn remount_ro(mp: &Path, existing_flags: u64) -> Result<(), String> {
            let c_mp = CString::new(mp.as_os_str().as_bytes())
                .map_err(|_| format!("mountpoint contains NUL byte: {}", mp.display()))?;
            let flags = libc::MS_REMOUNT | libc::MS_BIND | libc::MS_RDONLY | existing_flags;
            // SAFETY: `c_mp` is a valid NUL-terminated mountpoint; preserving
            // `existing_flags` retains kernel-locked mount attributes in userns.
            let rc = unsafe {
                libc::mount(
                    std::ptr::null(),
                    c_mp.as_ptr(),
                    std::ptr::null(),
                    flags,
                    std::ptr::null(),
                )
            };
            if rc != 0 {
                return Err(format!(
                    "remount read-only failed for `{}` (flags={flags:#x}): {}",
                    mp.display(),
                    io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        /// Shared mountpoint remount logic used identically by both runtime
        /// isolation and `--probe` so probe never reports `available: true` when
        /// runtime fails closed on a mountpoint such as `/dev/pts`,
        /// `/sys/fs/cgroup`, or a FUSE mount.
        pub(super) fn remount_all_readonly_except<F>(
            mounts: &BTreeMap<PathBuf, u64>,
            exempt: &[&Path],
            mut do_remount: F,
        ) -> Result<(), String>
        where
            F: FnMut(&Path, u64) -> Result<(), String>,
        {
            for (mp, &flags) in mounts {
                if (flags & libc::MS_RDONLY) != 0 {
                    continue;
                }
                if exempt.iter().any(|e| mp == e) {
                    continue;
                }
                do_remount(mp, flags)?;
            }
            Ok(())
        }

        pub(super) fn isolate_readonly_except(
            worktree_dir: &Path,
            temp_dir: &Path,
            read_only_worktree: bool,
            unshare_net: bool,
        ) -> Result<(), String> {
            enter_user_and_mount_ns(unshare_net)?;
            let mounts = read_top_mounts()?;

            // Bind writable targets onto themselves first so they keep independent
            // RW mounts when their parent mountpoints are remounted RO.
            let mut exempt = Vec::with_capacity(2);
            if !read_only_worktree {
                bind_self(worktree_dir)?;
                exempt.push(worktree_dir);
            }
            if read_only_worktree || !temp_dir.starts_with(worktree_dir) {
                bind_self(temp_dir)?;
                exempt.push(temp_dir);
            }

            remount_all_readonly_except(&mounts, &exempt, remount_ro)
        }

        pub(super) fn probe_readonly_mount_ns(unshare_net: bool) -> Result<(), String> {
            enter_user_and_mount_ns(unshare_net)?;
            let mounts = read_top_mounts()?;
            remount_all_readonly_except(&mounts, &[], remount_ro)
        }
    }
}

/// Applies Linux kernel Landlock write confinement to the current process,
/// with optional read-only worktree and `CLONE_NEWNET` network namespace isolation.
#[cfg(target_os = "linux")]
pub fn apply_landlock_policy_with_options(
    worktree_dir: &Path,
    temp_dir: &Path,
    read_only_worktree: bool,
    unshare_net: bool,
) -> Result<u32, SandboxError> {
    linux_impl::apply_landlock_policy_with_options(
        worktree_dir,
        temp_dir,
        read_only_worktree,
        unshare_net,
    )
}

#[cfg(target_os = "linux")]
pub fn apply_landlock_policy_full(
    worktree_dir: &Path,
    temp_dir: &Path,
    read_only_worktree: bool,
    unshare_net: bool,
    minimal_ro_root: bool,
    extra_ro_dirs: &[PathBuf],
    wt_excluded_names: &[String],
) -> Result<u32, SandboxError> {
    linux_impl::apply_landlock_policy_full(
        worktree_dir,
        temp_dir,
        read_only_worktree,
        unshare_net,
        minimal_ro_root,
        extra_ro_dirs,
        wt_excluded_names,
    )
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
pub fn apply_landlock_policy_full(
    _worktree_dir: &Path,
    _temp_dir: &Path,
    _read_only_worktree: bool,
    _unshare_net: bool,
    _minimal_ro_root: bool,
    _extra_ro_dirs: &[PathBuf],
    _wt_excluded_names: &[String],
) -> Result<u32, SandboxError> {
    Err(SandboxError::Landlock(
        "Landlock sandboxing is only supported on Linux".to_owned(),
    ))
}

#[cfg(not(target_os = "linux"))]
pub fn apply_landlock_policy_with_options(
    _worktree_dir: &Path,
    _temp_dir: &Path,
    _read_only_worktree: bool,
    _unshare_net: bool,
) -> Result<u32, SandboxError> {
    Err(SandboxError::Landlock(
        "Landlock is only supported on Linux".to_owned(),
    ))
}

/// Applies Linux kernel Landlock write confinement to the current process,
/// optionally keeping `worktree_dir` read-only.
pub fn apply_landlock_policy_with_mode(
    worktree_dir: &Path,
    temp_dir: &Path,
    read_only_worktree: bool,
) -> Result<u32, SandboxError> {
    apply_landlock_policy_with_options(worktree_dir, temp_dir, read_only_worktree, false)
}

/// Applies Linux kernel Landlock write confinement to the current process.
pub fn apply_landlock_policy(worktree_dir: &Path, temp_dir: &Path) -> Result<u32, SandboxError> {
    apply_landlock_policy_with_options(worktree_dir, temp_dir, false, false)
}

/// Probes Landlock ABI >= v3 and unprivileged user/mount namespace read-only
/// remount support (plus `CLONE_NEWNET` when `unshare_net` is set) in the
/// current (single-threaded) helper process.
#[cfg(target_os = "linux")]
pub fn probe_mount_ns_in_helper_with_options(unshare_net: bool) -> Result<u32, SandboxError> {
    linux_impl::probe_mount_ns_in_helper_with_options(unshare_net)
}

#[cfg(not(target_os = "linux"))]
pub fn probe_mount_ns_in_helper_with_options(_unshare_net: bool) -> Result<u32, SandboxError> {
    Err(SandboxError::Landlock(
        "Landlock is only supported on Linux".to_owned(),
    ))
}

/// Probes Landlock ABI >= v3 and unprivileged user/mount namespace read-only
/// remount support in the current (single-threaded) helper process.
pub fn probe_mount_ns_in_helper() -> Result<u32, SandboxError> {
    probe_mount_ns_in_helper_with_options(false)
}

/// Probes kernel Landlock ABI support, verifies `coranto-landlock-exec` exists
/// and is executable, and runs `<helper> --probe` (plus `--unshare-net` when
/// requested) in a child process to confirm unprivileged namespace support
/// without mutating the caller's namespaces.
#[cfg(target_os = "linux")]
pub fn probe_landlock_with_options(helper_bin: Option<&Path>, unshare_net: bool) -> LandlockProbe {
    let abi_version = match linux_impl::probe_kernel_abi() {
        Ok(abi) => abi,
        Err(err) => {
            return LandlockProbe {
                available: false,
                abi_version: None,
                helper_bin: helper_bin.map(Path::to_path_buf),
                error: Some(err),
                remediation: vec![
                    "Upgrade to Linux 6.2+ (Landlock ABI v3+) with `CONFIG_SECURITY_LANDLOCK=y` and `landlock` enabled in the kernel `lsm=` parameter."
                        .to_owned(),
                ],
            };
        }
    };

    if let Err(err) = validate_abi_supported(abi_version) {
        return LandlockProbe {
            available: false,
            abi_version: Some(abi_version),
            helper_bin: helper_bin.map(Path::to_path_buf),
            error: Some(err),
            remediation: vec![
                "Upgrade to Linux 6.2+ (Landlock ABI v3+) for LANDLOCK_ACCESS_FS_TRUNCATE enforcement, or install and enable bubblewrap (`bwrap`)."
                    .to_owned(),
            ],
        };
    }

    let resolved_helper = resolve_helper_bin(helper_bin);
    let Some(helper) = resolved_helper else {
        return LandlockProbe {
            available: false,
            abi_version: Some(abi_version),
            helper_bin: None,
            error: Some("`coranto-landlock-exec` helper binary not found".to_owned()),
            remediation: vec![
                "Ensure `coranto-landlock-exec` is installed alongside `corantod` or configured explicitly."
                    .to_owned(),
            ],
        };
    };

    if !is_executable_file(&helper) {
        return LandlockProbe {
            available: false,
            abi_version: Some(abi_version),
            helper_bin: Some(helper.clone()),
            error: Some(format!(
                "Landlock helper `{}` does not exist or is not executable",
                helper.display()
            )),
            remediation: vec![format!(
                "Build/install `{}` with executable permissions.",
                helper.display()
            )],
        };
    }

    if let Err(err) = run_helper_probe(&helper, unshare_net) {
        return LandlockProbe {
            available: false,
            abi_version: Some(abi_version),
            helper_bin: Some(helper),
            error: Some(err),
            remediation: vec![
                "Landlock alone cannot confine host metadata mutations (`chmod`/`chown`/`xattr`) without breaking in-worktree `chmod`. Enable unprivileged user/mount namespaces (e.g., `sysctl -w kernel.unprivileged_userns_clone=1`) or install and enable bubblewrap (`bwrap`)."
                    .to_owned(),
            ],
        };
    }

    LandlockProbe {
        available: true,
        abi_version: Some(abi_version),
        helper_bin: Some(helper),
        error: None,
        remediation: Vec::new(),
    }
}

#[cfg(target_os = "linux")]
fn run_helper_probe(helper: &Path, unshare_net: bool) -> Result<(), String> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

    let mut cmd = Command::new(helper);
    cmd.arg("--probe");
    if unshare_net {
        cmd.arg("--unshare-net");
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn Landlock helper probe: {err}"))?;

    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let out = child
                    .wait_with_output()
                    .map_err(|err| format!("failed to read Landlock helper probe output: {err}"))?;
                if out.status.success() {
                    return Ok(());
                }
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let detail = if stderr.is_empty() {
                    format!("exit status {}", out.status)
                } else {
                    stderr
                };
                return Err(format!("Landlock mount-namespace probe failed: {detail}"));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Landlock mount-namespace probe timed out after {PROBE_TIMEOUT:?}"
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(format!("failed waiting on Landlock helper probe: {err}")),
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn probe_landlock_with_options(helper_bin: Option<&Path>, _unshare_net: bool) -> LandlockProbe {
    LandlockProbe {
        available: false,
        abi_version: None,
        helper_bin: helper_bin.map(Path::to_path_buf),
        error: Some("Landlock sandboxing is only supported on Linux".to_owned()),
        remediation: vec![
            "Run Coranto on Linux with bubblewrap (`bwrap`) or Landlock enabled.".to_owned(),
        ],
    }
}

/// Probes kernel Landlock ABI support and helper binary readiness without
/// requiring `CLONE_NEWNET`.
pub fn probe_landlock(helper_bin: Option<&Path>) -> LandlockProbe {
    probe_landlock_with_options(helper_bin, false)
}

#[cfg(target_os = "linux")]
fn resolve_helper_bin(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Some(from_env) = std::env::var_os("CORANTO_LANDLOCK_EXEC") {
        if !from_env.is_empty() {
            return Some(PathBuf::from(from_env));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("coranto-landlock-exec");
            if sibling.exists() {
                return Some(sibling);
            }
            // Cargo unit/integration test binaries live in `target/<profile>/deps/`.
            if dir.file_name().is_some_and(|n| n == "deps") {
                if let Some(parent) = dir.parent() {
                    let candidate = parent.join("coranto-landlock-exec");
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111 != 0),
        Err(_) => false,
    }
}

/// Builds a [`CliSpec`] invoking `coranto-landlock-exec` with optional
/// minimal read-only root, extra read-only dirs, and excluded worktree entries.
#[allow(clippy::too_many_arguments)]
pub fn build_landlock_cli_spec_full(
    helper_bin: &Path,
    paths: &ValidatedSandboxPaths,
    sanitized_env: &SanitizedEnv,
    read_only_worktree: bool,
    unshare_net: bool,
    minimal_ro_root: bool,
    extra_ro_dirs: &[PathBuf],
    wt_excluded_names: &[String],
    program: &OsString,
    args: &[OsString],
) -> CliSpec {
    let mut spec = CliSpec::new(helper_bin.as_os_str());
    spec.env_clear = true;
    for (k, v) in sanitized_env.vars() {
        spec.env_set.insert(k.clone(), v.clone());
    }
    spec.cwd = Some(paths.cwd.clone());

    spec.args.extend([
        OsString::from("--worktree"),
        paths.worktree_dir.as_os_str().to_os_string(),
        OsString::from("--temp-dir"),
        paths.temp_dir.as_os_str().to_os_string(),
        OsString::from("--chdir"),
        paths.cwd.as_os_str().to_os_string(),
    ]);
    if read_only_worktree {
        spec.args.push(OsString::from("--ro-worktree"));
    }
    if unshare_net {
        spec.args.push(OsString::from("--unshare-net"));
    }
    if minimal_ro_root {
        spec.args.push(OsString::from("--minimal-ro-root"));
    }
    for dir in extra_ro_dirs {
        spec.args
            .extend([OsString::from("--ro-dir"), dir.as_os_str().to_os_string()]);
    }
    for name in wt_excluded_names {
        spec.args
            .extend([OsString::from("--wt-exclude"), OsString::from(name)]);
    }
    spec.args.push(OsString::from("--"));
    spec.args.push(program.clone());
    spec.args.extend(args.iter().cloned());

    spec
}

/// Builds a [`CliSpec`] invoking `coranto-landlock-exec` to apply kernel
/// Landlock write confinement (and optional read-only worktree / `CLONE_NEWNET`
/// network isolation) before `execvp`-ing `program`.
pub fn build_landlock_cli_spec_with_options(
    helper_bin: &Path,
    paths: &ValidatedSandboxPaths,
    sanitized_env: &SanitizedEnv,
    read_only_worktree: bool,
    unshare_net: bool,
    program: &OsString,
    args: &[OsString],
) -> CliSpec {
    build_landlock_cli_spec_full(
        helper_bin,
        paths,
        sanitized_env,
        read_only_worktree,
        unshare_net,
        false,
        &[],
        &[],
        program,
        args,
    )
}

/// Builds a [`CliSpec`] invoking `coranto-landlock-exec` without `CLONE_NEWNET`.
pub fn build_landlock_cli_spec(
    helper_bin: &Path,
    paths: &ValidatedSandboxPaths,
    sanitized_env: &SanitizedEnv,
    read_only_worktree: bool,
    program: &OsString,
    args: &[OsString],
) -> CliSpec {
    build_landlock_cli_spec_with_options(
        helper_bin,
        paths,
        sanitized_env,
        read_only_worktree,
        false,
        program,
        args,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_landlock_abi_below_v3_and_accepts_v3_plus() {
        for abi in [0, 1, 2] {
            let err = validate_abi_supported(abi).expect_err("ABI < 3 must fail closed");
            assert!(
                err.contains("LANDLOCK_ACCESS_FS_TRUNCATE"),
                "error should explain missing truncate right for ABI v{abi}: {err}"
            );
            assert!(
                err.contains("ABI v3+"),
                "error should state minimum ABI v3+ for ABI v{abi}: {err}"
            );
        }

        for abi in [3, 4, 5, 12] {
            assert_eq!(
                validate_abi_supported(abi).expect("ABI >= 3 must be accepted"),
                abi
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn remount_all_readonly_except_shares_enumeration_and_fail_closed_policy() {
        use std::collections::BTreeMap;

        let mut mounts = BTreeMap::new();
        mounts.insert(PathBuf::from("/"), 0u64);
        mounts.insert(PathBuf::from("/proc"), libc::MS_RDONLY);
        mounts.insert(PathBuf::from("/dev/pts"), libc::MS_NOSUID);
        mounts.insert(PathBuf::from("/sys/fs/cgroup"), libc::MS_NODEV);
        mounts.insert(PathBuf::from("/mnt/fuse"), 0u64);
        mounts.insert(PathBuf::from("/wt/item-1"), 0u64);
        mounts.insert(PathBuf::from("/tmp/sbx"), 0u64);

        // Probe mode (no exemptions) attempts every non-MS_RDONLY mountpoint.
        let mut probed = Vec::new();
        linux_impl::test_remount_all_readonly_except(&mounts, &[], |mp, _| {
            probed.push(mp.to_path_buf());
            Ok(())
        })
        .expect("probe remount succeeds when all mounts allow RO");
        assert!(!probed.contains(&PathBuf::from("/proc")));
        for required in [
            "/",
            "/dev/pts",
            "/sys/fs/cgroup",
            "/mnt/fuse",
            "/wt/item-1",
            "/tmp/sbx",
        ] {
            assert!(
                probed.contains(&PathBuf::from(required)),
                "probe must check `{required}`, got {probed:?}"
            );
        }

        // Runtime mode skips only explicit writable exemptions and checks the rest.
        let wt = Path::new("/wt/item-1");
        let tmp = Path::new("/tmp/sbx");
        let mut runtime_visited = Vec::new();
        linux_impl::test_remount_all_readonly_except(&mounts, &[wt, tmp], |mp, _| {
            runtime_visited.push(mp.to_path_buf());
            Ok(())
        })
        .expect("runtime remount succeeds");
        assert!(!runtime_visited.contains(&wt.to_path_buf()));
        assert!(!runtime_visited.contains(&tmp.to_path_buf()));
        assert!(!runtime_visited.contains(&PathBuf::from("/proc")));
        assert!(runtime_visited.contains(&PathBuf::from("/dev/pts")));
        assert!(runtime_visited.contains(&PathBuf::from("/sys/fs/cgroup")));
        assert!(runtime_visited.contains(&PathBuf::from("/mnt/fuse")));

        // Failure on /dev/pts, /sys/fs/cgroup, or FUSE fails closed in both modes.
        for failing in ["/dev/pts", "/sys/fs/cgroup", "/mnt/fuse"] {
            let probe_err = linux_impl::test_remount_all_readonly_except(&mounts, &[], |mp, _| {
                if mp == Path::new(failing) {
                    return Err(format!("EPERM on {failing}"));
                }
                Ok(())
            })
            .expect_err("probe must fail closed when non-root mount fails");
            let runtime_err =
                linux_impl::test_remount_all_readonly_except(&mounts, &[wt, tmp], |mp, _| {
                    if mp == Path::new(failing) {
                        return Err(format!("EPERM on {failing}"));
                    }
                    Ok(())
                })
                .expect_err("runtime must fail closed when non-root mount fails");
            assert_eq!(probe_err, runtime_err);
        }
    }

    #[test]
    fn build_landlock_cli_spec_with_options_emits_unshare_net_flag() {
        let paths = ValidatedSandboxPaths {
            wt_root: PathBuf::from("/wt"),
            worktree_dir: PathBuf::from("/wt/repo/item"),
            temp_dir: PathBuf::from("/tmp/sbx"),
            cwd: PathBuf::from("/wt/repo/item"),
        };
        let env = SanitizedEnv::from_pairs([("PATH", "/usr/bin")]);
        let spec_without = build_landlock_cli_spec_with_options(
            Path::new("/usr/bin/coranto-landlock-exec"),
            &paths,
            &env,
            false,
            false,
            &OsString::from("/bin/true"),
            &[],
        );
        assert!(!spec_without.args.iter().any(|a| a == "--unshare-net"));

        let spec_with = build_landlock_cli_spec_with_options(
            Path::new("/usr/bin/coranto-landlock-exec"),
            &paths,
            &env,
            true,
            true,
            &OsString::from("/bin/true"),
            &[],
        );
        assert!(spec_with.args.iter().any(|a| a == "--ro-worktree"));
        assert!(spec_with.args.iter().any(|a| a == "--unshare-net"));
    }
}
