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

    /// Applies kernel-enforced Landlock write confinement AND a `seccomp-bpf`
    /// metadata-mutation filter (`chmod`/`chown`/`xattr` denied with `EPERM`)
    /// to the current process: the entire filesystem is read-only/executable,
    /// standard null/zero/full/tty character devices remain readable/writable,
    /// and full write access is granted strictly to `worktree_dir` and `temp_dir`.
    pub fn apply_landlock_policy(
        worktree_dir: &Path,
        temp_dir: &Path,
    ) -> Result<u32, SandboxError> {
        let abi = probe_kernel_abi()
            .and_then(crate::landlock::validate_abi_supported)
            .map_err(SandboxError::Landlock)?;
        seccomp_metadata::probe_support().map_err(SandboxError::Landlock)?;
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

        // Base read-only + execute policy for the entire filesystem.
        add_path_rule(&ruleset_fd, Path::new("/"), READ_ONLY_DIR_ACCESS, true)?;

        // Allow writing to standard sink/terminal character devices without
        // granting write access to any other path under `/dev`.
        for dev in ["/dev/null", "/dev/zero", "/dev/full", "/dev/tty"] {
            let p = Path::new(dev);
            if p.exists() {
                // Non-directory paths may only receive file-level rights (`READ_FILE | WRITE_FILE`).
                add_path_rule(&ruleset_fd, p, CHAR_DEV_RW_ACCESS, false)?;
            }
        }

        // Grant full read-write strictly inside the validated worktree and temp dirs.
        add_path_rule(&ruleset_fd, worktree_dir, handled_fs, true)?;
        if !temp_dir.starts_with(worktree_dir) {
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

        // Landlock does not mediate `chmod`, `chown`, or `xattr` mutations.
        // Install a tight seccomp-bpf filter denying those syscalls with `EPERM`
        // (and rejecting mismatched/compat ABIs) so agents cannot mutate metadata
        // on user-owned paths outside the worktree.
        seccomp_metadata::apply_filter().map_err(SandboxError::Landlock)?;

        Ok(abi)
    }

    pub fn probe_seccomp_metadata() -> Result<(), String> {
        seccomp_metadata::probe_support()
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    mod seccomp_metadata {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct SockFilter {
            code: u16,
            jt: u8,
            jf: u8,
            k: u32,
        }

        #[repr(C)]
        struct SockFprog {
            len: u16,
            filter: *const SockFilter,
        }

        // Classic BPF opcode constants (`linux/bpf_common.h`).
        const BPF_LD_W_ABS: u16 = 0x20;
        const BPF_JMP_JEQ_K: u16 = 0x15;
        #[cfg(target_arch = "x86_64")]
        const BPF_JMP_JGE_K: u16 = 0x35;
        const BPF_RET_K: u16 = 0x06;

        // `struct seccomp_data` field offsets (`linux/seccomp.h`).
        const SECCOMP_DATA_NR_OFFSET: u32 = 0;
        const SECCOMP_DATA_ARCH_OFFSET: u32 = 4;

        // Seccomp operations and return codes (`linux/seccomp.h`).
        const SECCOMP_SET_MODE_FILTER: u32 = 1;
        const SECCOMP_GET_ACTION_AVAIL: u32 = 2;
        const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
        const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
        const SECCOMP_RET_DATA: u32 = 0x0000_ffff;

        #[cfg(target_arch = "x86_64")]
        const EXPECTED_AUDIT_ARCH: u32 = 0xc000_003e; // AUDIT_ARCH_X86_64
        #[cfg(target_arch = "aarch64")]
        const EXPECTED_AUDIT_ARCH: u32 = 0xc000_00b7; // AUDIT_ARCH_AARCH64

        // Unified Linux syscall numbers (Linux 6.6+ / 6.13+) that may not be
        // present in older `libc` crate versions.
        const SYS_FCHMODAT2: u32 = 452;
        const SYS_SETXATTRAT: u32 = 463;
        const SYS_REMOVEXATTRAT: u32 = 466;

        #[cfg(target_arch = "x86_64")]
        const X32_SYSCALL_BIT: u32 = 0x4000_0000;

        #[cfg(target_arch = "x86_64")]
        const DENIED_METADATA_SYSCALLS: &[u32] = &[
            libc::SYS_chmod as u32,
            libc::SYS_fchmod as u32,
            libc::SYS_fchmodat as u32,
            SYS_FCHMODAT2,
            libc::SYS_chown as u32,
            libc::SYS_lchown as u32,
            libc::SYS_fchown as u32,
            libc::SYS_fchownat as u32,
            libc::SYS_setxattr as u32,
            libc::SYS_lsetxattr as u32,
            libc::SYS_fsetxattr as u32,
            libc::SYS_removexattr as u32,
            libc::SYS_lremovexattr as u32,
            libc::SYS_fremovexattr as u32,
            SYS_SETXATTRAT,
            SYS_REMOVEXATTRAT,
        ];

        #[cfg(target_arch = "aarch64")]
        const DENIED_METADATA_SYSCALLS: &[u32] = &[
            libc::SYS_fchmod as u32,
            libc::SYS_fchmodat as u32,
            SYS_FCHMODAT2,
            libc::SYS_fchown as u32,
            libc::SYS_fchownat as u32,
            libc::SYS_setxattr as u32,
            libc::SYS_lsetxattr as u32,
            libc::SYS_fsetxattr as u32,
            libc::SYS_removexattr as u32,
            libc::SYS_lremovexattr as u32,
            libc::SYS_fremovexattr as u32,
            SYS_SETXATTRAT,
            SYS_REMOVEXATTRAT,
        ];

        const fn stmt(code: u16, k: u32) -> SockFilter {
            SockFilter {
                code,
                jt: 0,
                jf: 0,
                k,
            }
        }

        const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
            SockFilter { code, jt, jf, k }
        }

        fn deny_eperm_action() -> u32 {
            SECCOMP_RET_ERRNO | ((libc::EPERM as u32) & SECCOMP_RET_DATA)
        }

        fn build_filter() -> Vec<SockFilter> {
            let deny_eperm = deny_eperm_action();
            let mut filter = Vec::with_capacity(DENIED_METADATA_SYSCALLS.len() + 8);

            // Reject non-native ABI syscalls (e.g. 32-bit compat `int 0x80` on x86_64).
            filter.push(stmt(BPF_LD_W_ABS, SECCOMP_DATA_ARCH_OFFSET));
            filter.push(jump(BPF_JMP_JEQ_K, EXPECTED_AUDIT_ARCH, 1, 0));
            filter.push(stmt(BPF_RET_K, deny_eperm));

            // Load syscall number.
            filter.push(stmt(BPF_LD_W_ABS, SECCOMP_DATA_NR_OFFSET));

            // On x86_64, reject x32 ABI syscalls (`nr >= __X32_SYSCALL_BIT`).
            #[cfg(target_arch = "x86_64")]
            {
                filter.push(jump(BPF_JMP_JGE_K, X32_SYSCALL_BIT, 0, 1));
                filter.push(stmt(BPF_RET_K, deny_eperm));
            }

            let deny_count = DENIED_METADATA_SYSCALLS.len();
            for (idx, &syscall_nr) in DENIED_METADATA_SYSCALLS.iter().enumerate() {
                // Skip remaining comparisons plus the shared ALLOW instruction
                // to land directly on the shared DENY return.
                let jt = u8::try_from(deny_count - idx).unwrap_or(0);
                filter.push(jump(BPF_JMP_JEQ_K, syscall_nr, jt, 0));
            }

            filter.push(stmt(BPF_RET_K, SECCOMP_RET_ALLOW));
            filter.push(stmt(BPF_RET_K, deny_eperm));
            filter
        }

        pub(super) fn probe_support() -> Result<(), String> {
            // SAFETY: `PR_GET_SECCOMP` takes no pointers and reports whether
            // seccomp is compiled into the kernel.
            let mode = unsafe { libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0) };
            if mode < 0 {
                return Err(format!(
                    "seccomp is unavailable (prctl PR_GET_SECCOMP failed: {})",
                    std::io::Error::last_os_error()
                ));
            }
            let action = SECCOMP_RET_ERRNO;
            // SAFETY: `action` is a valid `u32` pointer queried read-only by
            // `SECCOMP_GET_ACTION_AVAIL`.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_seccomp,
                    SECCOMP_GET_ACTION_AVAIL,
                    0u32,
                    (&raw const action).cast::<libc::c_void>(),
                )
            };
            if rc != 0 {
                return Err(format!(
                    "seccomp-bpf SECCOMP_RET_ERRNO is unavailable: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        pub(super) fn apply_filter() -> Result<(), String> {
            let filter = build_filter();
            let len = u16::try_from(filter.len())
                .map_err(|_| format!("seccomp BPF program too large: {}", filter.len()))?;
            let prog = SockFprog {
                len,
                filter: filter.as_ptr(),
            };
            // SAFETY: `PR_SET_NO_NEW_PRIVS` was already enabled by the caller,
            // and `prog` points to a valid BPF program live for this syscall.
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_seccomp,
                    SECCOMP_SET_MODE_FILTER,
                    0u32,
                    (&raw const prog).cast::<libc::c_void>(),
                )
            };
            if rc != 0 {
                return Err(format!(
                    "seccomp(SECCOMP_SET_MODE_FILTER) failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    mod seccomp_metadata {
        pub(super) fn probe_support() -> Result<(), String> {
            Err(
                "Landlock fallback seccomp-bpf metadata confinement is only implemented on Linux x86_64 and aarch64"
                    .to_owned(),
            )
        }

        pub(super) fn apply_filter() -> Result<(), String> {
            probe_support()
        }
    }
}

/// Applies Linux kernel Landlock write confinement to the current process.
#[cfg(target_os = "linux")]
pub fn apply_landlock_policy(worktree_dir: &Path, temp_dir: &Path) -> Result<u32, SandboxError> {
    linux_impl::apply_landlock_policy(worktree_dir, temp_dir)
}

#[cfg(not(target_os = "linux"))]
pub fn apply_landlock_policy(_worktree_dir: &Path, _temp_dir: &Path) -> Result<u32, SandboxError> {
    Err(SandboxError::Landlock(
        "Landlock is only supported on Linux".to_owned(),
    ))
}

/// Probes kernel Landlock ABI support and verifies that the `coranto-landlock-exec`
/// trampoline binary exists and is executable.
#[cfg(target_os = "linux")]
pub fn probe_landlock(helper_bin: Option<&Path>) -> LandlockProbe {
    let abi_version = match linux_impl::probe_kernel_abi() {
        Ok(abi) => abi,
        Err(err) => {
            return LandlockProbe {
                available: false,
                abi_version: None,
                helper_bin: helper_bin.map(Path::to_path_buf),
                error: Some(err),
                remediation: vec![
                    "Upgrade to Linux 5.13+ with `CONFIG_SECURITY_LANDLOCK=y` and `landlock` enabled in the kernel `lsm=` parameter."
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

    if let Err(err) = linux_impl::probe_seccomp_metadata() {
        return LandlockProbe {
            available: false,
            abi_version: Some(abi_version),
            helper_bin: helper_bin.map(Path::to_path_buf),
            error: Some(err),
            remediation: vec![
                "Enable Linux `CONFIG_SECCOMP_FILTER=y` on x86_64/aarch64 for Landlock metadata-mutation confinement, or install and enable bubblewrap (`bwrap`)."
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

    LandlockProbe {
        available: true,
        abi_version: Some(abi_version),
        helper_bin: Some(helper),
        error: None,
        remediation: Vec::new(),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn probe_landlock(helper_bin: Option<&Path>) -> LandlockProbe {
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

/// Builds a [`CliSpec`] invoking `coranto-landlock-exec` to apply kernel
/// Landlock write confinement before `execvp`-ing `program`.
pub fn build_landlock_cli_spec(
    helper_bin: &Path,
    paths: &ValidatedSandboxPaths,
    sanitized_env: &SanitizedEnv,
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
        OsString::from("--"),
        program.clone(),
    ]);
    spec.args.extend(args.iter().cloned());

    spec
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
}
