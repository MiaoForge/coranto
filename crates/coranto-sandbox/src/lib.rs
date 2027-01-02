use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use coranto_cli::CliSpec;
use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
use tempfile::{NamedTempFile, TempDir};

pub mod bwrap;
pub mod env;
pub mod landlock;
pub mod paths;
#[cfg(target_os = "macos")]
mod seatbelt;

pub use bwrap::RoOverlayBind;
pub use env::{is_sensitive_env_key, SanitizedEnv, STRIPPED_ENV_KEYS, STRIPPED_ENV_PREFIXES};
pub use paths::{
    discover_sensitive_paths, discover_sensitive_paths_with_roots, validate_cwd, validate_temp_dir,
    validate_temp_dir_with_roots, validate_worktree_dir, validate_worktree_dir_with_roots,
    SensitivePathRoots, SensitivePaths, ValidatedSandboxPaths,
};

/// Minimal read-only system and toolchain roots exposed when
/// [`SandboxSpec::minimal_ro_root`] is enabled. Arbitrary host paths such as
/// `$HOME`, `/var`, and `/root` are never included.
#[cfg(target_os = "macos")]
pub const MINIMAL_SYSTEM_RO_PATHS: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/System",
    "/Library/Developer/CommandLineTools",
    "/Applications/Xcode.app",
    "/opt/homebrew",
    "/usr/local",
    "/private/var/db/dyld",
    "/private/etc/localtime",
];

/// Minimal read-only system and toolchain roots exposed when
/// [`SandboxSpec::minimal_ro_root`] is enabled. Arbitrary host paths such as
/// `$HOME`, `/var`, and `/root` are never included.
#[cfg(not(target_os = "macos"))]
pub const MINIMAL_SYSTEM_RO_PATHS: &[&str] = &[
    "/usr",
    "/lib",
    "/lib64",
    "/lib32",
    "/bin",
    "/sbin",
    "/etc/alternatives",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/localtime",
    "/nix",
];

/// Collects sorted, non-symlink top-level entries from `dir` excluding any plain
/// filename listed in `excluded_names`. Returns `(entry_path, is_dir)`.
pub(crate) fn allowed_top_level_entries(
    dir: &std::path::Path,
    excluded_names: &[String],
) -> Vec<(PathBuf, bool)> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(std::ffi::OsString, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !(file_type.is_dir() || file_type.is_file()) {
            continue;
        }
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|s| excluded_names.iter().any(|ex| ex == s))
        {
            continue;
        }
        entries.push((name, entry.path(), file_type.is_dir()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
        .into_iter()
        .map(|(_, path, is_dir)| (path, is_dir))
        .collect()
}

pub(crate) fn validate_plain_entry_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

/// Escape file URL delimiters and ccache's option separator for local cache paths.
pub fn cache_url_path(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('|', "%7C")
        .replace('#', "%23")
        .replace('?', "%3F")
}

/// Controls how [`probe_sandbox`] selects an OS confinement backend.
///
/// No variant ever permits unsandboxed execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendPreference {
    /// Use Seatbelt on macOS. On Linux prefer `bwrap` (mount/PID/IPC isolation + credential directory masking),
    /// then fall back to kernel `landlock` write confinement. Fail closed if neither works.
    #[default]
    Auto,
    /// Require `bwrap`; fail closed with [`SandboxError::Unavailable`] otherwise.
    BwrapOnly,
    /// Require `landlock`; fail closed with [`SandboxError::Unavailable`] otherwise.
    LandlockOnly,
    /// Always fail closed with [`SandboxError::Unavailable`].
    Disabled,
}

/// Configuration for probing and constructing sandboxed subprocess invocations.
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub preference: BackendPreference,
    pub bwrap_bin: PathBuf,
    pub landlock_exec_bin: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub coranto_home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub unshare_net: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            preference: BackendPreference::Auto,
            bwrap_bin: PathBuf::from("bwrap"),
            landlock_exec_bin: None,
            home_dir: std::env::var_os("HOME").map(PathBuf::from),
            coranto_home: None,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            xdg_runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            unshare_net: false,
        }
    }
}

/// Selected, verified sandbox backend ready to wrap [`CliSpec`] commands.
#[derive(Debug, Clone)]
pub enum SandboxBackend {
    #[cfg(target_os = "macos")]
    Seatbelt,
    Bwrap {
        bwrap_bin: PathBuf,
        version: Option<String>,
    },
    Landlock {
        helper_bin: PathBuf,
        abi_version: u32,
    },
}

impl SandboxBackend {
    pub fn kind(&self) -> SandboxBackendKind {
        match self {
            #[cfg(target_os = "macos")]
            Self::Seatbelt => SandboxBackendKind::Seatbelt,
            Self::Bwrap { .. } => SandboxBackendKind::Bwrap,
            Self::Landlock { .. } => SandboxBackendKind::Landlock,
        }
    }
}

/// Typed errors emitted when sandbox preflight, path validation, or confinement fails.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("sandbox unavailable: {reason}")]
    Unavailable {
        reason: String,
        diagnostics: Box<SandboxDiagnosticsDto>,
    },
    #[error("invalid worktree path `{path}`: {reason}")]
    InvalidWorktreePath { path: PathBuf, reason: String },
    #[error("invalid temp directory `{path}`: {reason}")]
    InvalidTempDir { path: PathBuf, reason: String },
    #[error("invalid working directory `{path}`: {reason}")]
    InvalidCwd { path: PathBuf, reason: String },
    #[error("failed to prepare sandbox: {0}")]
    Io(#[from] std::io::Error),
    #[error("landlock confinement failed: {0}")]
    Landlock(String),
}

/// Result of sandbox preflight detection, always carrying structured diagnostics.
#[derive(Debug, Clone)]
pub struct SandboxProbe {
    pub backend: Option<SandboxBackend>,
    pub diagnostics: SandboxDiagnosticsDto,
}

impl SandboxProbe {
    /// Returns the active backend or fails closed with [`SandboxError::Unavailable`].
    pub fn require_backend(&self) -> Result<&SandboxBackend, SandboxError> {
        match &self.backend {
            Some(backend) => Ok(backend),
            None => Err(SandboxError::Unavailable {
                reason: self
                    .diagnostics
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "no supported OS sandbox is available".to_owned()),
                diagnostics: Box::new(self.diagnostics.clone()),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    preference: u8,
    bwrap_bin: PathBuf,
    landlock_exec_bin: Option<PathBuf>,
    unshare_net: bool,
    path_env: Option<OsString>,
}

impl ProbeCacheKey {
    fn from_config(config: &SandboxConfig) -> Self {
        let preference = match config.preference {
            BackendPreference::Auto => 0,
            BackendPreference::BwrapOnly => 1,
            BackendPreference::LandlockOnly => 2,
            BackendPreference::Disabled => 3,
        };
        let path_env = if config.bwrap_bin.is_relative() {
            std::env::var_os("PATH")
        } else {
            None
        };
        Self {
            preference,
            bwrap_bin: config.bwrap_bin.clone(),
            landlock_exec_bin: config.landlock_exec_bin.clone(),
            unshare_net: config.unshare_net,
            path_env,
        }
    }
}

fn probe_cache() -> &'static Mutex<HashMap<ProbeCacheKey, SandboxProbe>> {
    static CACHE: OnceLock<Mutex<HashMap<ProbeCacheKey, SandboxProbe>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Probes available OS confinement backends, reusing cached results for
/// identical `(preference, bwrap_bin, landlock_exec_bin, unshare_net)` configs
/// so callers avoid redundant blocking subprocess probes.
///
/// Always run this via `tokio::task::spawn_blocking` when called from an async
/// context.
pub fn probe_sandbox_cached(config: &SandboxConfig) -> SandboxProbe {
    let key = ProbeCacheKey::from_config(config);
    {
        let cache = probe_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = cache.get(&key) {
            return cached.clone();
        }
    }
    let probed = probe_sandbox(config);
    let mut cache = probe_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.entry(key).or_insert_with(|| probed.clone()).clone()
}

/// Probes available OS confinement backends according to `config`.
///
/// This function never silently falls back to unsandboxed execution; when no
/// backend is usable, `backend` is `None` and `diagnostics.backend` is
/// [`SandboxBackendKind::Unavailable`] with concrete remediation hints.
pub fn probe_sandbox(config: &SandboxConfig) -> SandboxProbe {
    #[cfg(target_os = "macos")]
    if config.preference == BackendPreference::Auto {
        return seatbelt::probe(config.unshare_net);
    }
    let bwrap_probe = if matches!(
        config.preference,
        BackendPreference::Auto | BackendPreference::BwrapOnly
    ) {
        Some(bwrap::probe_bwrap(&config.bwrap_bin))
    } else {
        None
    };

    let landlock_probe = match config.preference {
        BackendPreference::LandlockOnly => Some(landlock::probe_landlock_with_options(
            config.landlock_exec_bin.as_deref(),
            config.unshare_net,
        )),
        BackendPreference::Auto => {
            let bwrap_ok = bwrap_probe.as_ref().is_some_and(|p| p.available);
            if bwrap_ok {
                None
            } else {
                Some(landlock::probe_landlock_with_options(
                    config.landlock_exec_bin.as_deref(),
                    config.unshare_net,
                ))
            }
        }
        BackendPreference::BwrapOnly | BackendPreference::Disabled => None,
    };

    let mut notes = Vec::new();
    let mut remediation = Vec::new();

    let (selected, kind, credential_dir_masking, unavailable_reason) = match config.preference {
        BackendPreference::Disabled => {
            let reason =
                "sandbox execution is disabled by configuration; failing closed".to_owned();
            remediation.push(
                "Enable OS sandboxing in the configuration before launching agents.".to_owned(),
            );
            (None, SandboxBackendKind::Unavailable, false, Some(reason))
        }
        BackendPreference::BwrapOnly => {
            if let Some(ref bp) = bwrap_probe {
                if bp.available {
                    let bin = bp.path.clone().unwrap_or_else(|| config.bwrap_bin.clone());
                    notes.push(
                        "bwrap enforces mount, PID, IPC, and UTS namespaces with credential directory masking."
                            .to_owned(),
                    );
                    (
                        Some(SandboxBackend::Bwrap {
                            bwrap_bin: bin,
                            version: bp.version.clone(),
                        }),
                        SandboxBackendKind::Bwrap,
                        true,
                        None,
                    )
                } else {
                    remediation.extend(bp.remediation.clone());
                    let reason = bp
                        .error
                        .clone()
                        .unwrap_or_else(|| "bwrap backend is unavailable".to_owned());
                    (None, SandboxBackendKind::Unavailable, false, Some(reason))
                }
            } else {
                (
                    None,
                    SandboxBackendKind::Unavailable,
                    false,
                    Some("bwrap probe did not run".to_owned()),
                )
            }
        }
        BackendPreference::LandlockOnly => {
            if let Some(ref lp) = landlock_probe {
                if lp.available {
                    let helper = lp.helper_bin.clone().unwrap_or_default();
                    let abi = lp
                        .abi_version
                        .unwrap_or(landlock::MIN_SUPPORTED_LANDLOCK_ABI);
                    notes.push(
                        "Landlock ABI v3+ with a private read-only mount namespace enforces write and metadata confinement (chmod/chown/xattr blocked outside worktree with EROFS; in-worktree chmod +x works). Credential directory read masking requires bwrap."
                            .to_owned(),
                    );
                    (
                        Some(SandboxBackend::Landlock {
                            helper_bin: helper,
                            abi_version: abi,
                        }),
                        SandboxBackendKind::Landlock,
                        false,
                        None,
                    )
                } else {
                    remediation.extend(lp.remediation.clone());
                    let reason = lp
                        .error
                        .clone()
                        .unwrap_or_else(|| "Landlock backend is unavailable".to_owned());
                    (None, SandboxBackendKind::Unavailable, false, Some(reason))
                }
            } else {
                (
                    None,
                    SandboxBackendKind::Unavailable,
                    false,
                    Some("Landlock probe did not run".to_owned()),
                )
            }
        }
        BackendPreference::Auto => {
            if let Some(ref bp) = bwrap_probe {
                if bp.available {
                    let bin = bp.path.clone().unwrap_or_else(|| config.bwrap_bin.clone());
                    notes.push(
                        "bwrap enforces mount, PID, IPC, and UTS namespaces with credential directory masking."
                            .to_owned(),
                    );
                    (
                        Some(SandboxBackend::Bwrap {
                            bwrap_bin: bin,
                            version: bp.version.clone(),
                        }),
                        SandboxBackendKind::Bwrap,
                        true,
                        None,
                    )
                } else if let Some(ref lp) = landlock_probe {
                    if lp.available {
                        let helper = lp.helper_bin.clone().unwrap_or_default();
                        let abi = lp
                            .abi_version
                            .unwrap_or(landlock::MIN_SUPPORTED_LANDLOCK_ABI);
                        notes.push(format!(
                            "Falling back from unavailable bwrap to Landlock ABI v{abi} write confinement."
                        ));
                        notes.push(
                            "Landlock ABI v3+ with a private read-only mount namespace enforces write and metadata confinement (chmod/chown/xattr blocked outside worktree with EROFS; in-worktree chmod +x works). Install/enable bwrap for credential directory read masking."
                                .to_owned(),
                        );
                        remediation.extend(bp.remediation.clone());
                        (
                            Some(SandboxBackend::Landlock {
                                helper_bin: helper,
                                abi_version: abi,
                            }),
                            SandboxBackendKind::Landlock,
                            false,
                            None,
                        )
                    } else {
                        remediation.extend(bp.remediation.clone());
                        remediation.extend(lp.remediation.clone());
                        let reason = format!(
                            "neither bwrap ({}) nor Landlock ({}) is available",
                            bp.error.as_deref().unwrap_or("unavailable"),
                            lp.error.as_deref().unwrap_or("unavailable")
                        );
                        (None, SandboxBackendKind::Unavailable, false, Some(reason))
                    }
                } else {
                    remediation.extend(bp.remediation.clone());
                    let reason = bp
                        .error
                        .clone()
                        .unwrap_or_else(|| "no sandbox backend available".to_owned());
                    (None, SandboxBackendKind::Unavailable, false, Some(reason))
                }
            } else {
                (
                    None,
                    SandboxBackendKind::Unavailable,
                    false,
                    Some("sandbox probe did not run".to_owned()),
                )
            }
        }
    };

    remediation.dedup();

    let diagnostics = SandboxDiagnosticsDto {
        backend: kind,
        enforced: selected.is_some(),
        credential_dir_masking,
        env_stripping: true,
        bwrap_path: bwrap_probe
            .as_ref()
            .and_then(|p| p.path.as_ref().map(|path| path.display().to_string())),
        bwrap_version: bwrap_probe.as_ref().and_then(|p| p.version.clone()),
        bwrap_error: bwrap_probe.as_ref().and_then(|p| p.error.clone()),
        landlock_abi: landlock_probe.as_ref().and_then(|p| p.abi_version),
        landlock_error: landlock_probe.as_ref().and_then(|p| p.error.clone()),
        unavailable_reason,
        notes,
        remediation,
    };

    SandboxProbe {
        backend: selected,
        diagnostics,
    }
}

/// Builder that validates paths, strips credentials, enforces fail-closed backend
/// selection, and produces a sandbox-wrapped [`CliSpec`].
#[derive(Debug, Clone)]
pub struct SandboxSpec {
    config: SandboxConfig,
    wt_root: PathBuf,
    worktree_dir: PathBuf,
    temp_dir: Option<PathBuf>,
    cwd: Option<PathBuf>,
    env: Option<SanitizedEnv>,
    precomputed_probe: Option<SandboxProbe>,
    read_only_worktree: bool,
    minimal_ro_root: bool,
    worktree_excluded_names: Vec<String>,
    read_only_dirs: Vec<PathBuf>,
    ro_binds: Vec<PathBuf>,
    ro_bind_maps: Vec<(PathBuf, PathBuf)>,
    ro_overlays: Vec<RoOverlayBind>,
    build_layout: bool,
}

impl SandboxSpec {
    pub fn new(
        config: SandboxConfig,
        wt_root: impl Into<PathBuf>,
        worktree_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config,
            wt_root: wt_root.into(),
            worktree_dir: worktree_dir.into(),
            temp_dir: None,
            cwd: None,
            env: None,
            precomputed_probe: None,
            read_only_worktree: false,
            minimal_ro_root: false,
            worktree_excluded_names: Vec::new(),
            read_only_dirs: Vec::new(),
            ro_binds: Vec::new(),
            ro_bind_maps: Vec::new(),
            ro_overlays: Vec::new(),
            build_layout: false,
        }
    }

    /// Reuses an already-computed [`SandboxProbe`] instead of invoking
    /// blocking `bwrap` / Landlock probe subprocesses again inside `prepare`.
    pub fn with_probe(mut self, probe: SandboxProbe) -> Self {
        self.precomputed_probe = Some(probe);
        self
    }

    /// Mounts `worktree_dir` read-only while keeping `temp_dir` writable.
    pub fn read_only_worktree(mut self, read_only: bool) -> Self {
        self.read_only_worktree = read_only;
        self
    }

    /// Restricts read visibility to [`MINIMAL_SYSTEM_RO_PATHS`], `temp_dir`,
    /// explicit `read_only_dirs`, and allowed worktree entries instead of
    /// exposing `/` or arbitrary host directories such as `$HOME`.
    ///
    /// Intended for read-only analysis tools (such as `clangd`) whose stdout/LSP
    /// responses can disclose contents of any readable file.
    pub fn minimal_ro_root(mut self, enabled: bool) -> Self {
        self.minimal_ro_root = enabled;
        self
    }

    /// Excludes named top-level entries (for example `.env`, `.env.*`, `.git`)
    /// from the sandboxed worktree view on all backends.
    pub fn worktree_excluded_names(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.worktree_excluded_names = names.into_iter().collect();
        self
    }

    /// Exposes an additional directory strictly read-only inside the sandbox.
    ///
    /// Useful when inputs live under `/tmp` (which `bwrap` hides with a fresh
    /// read-only tmpfs) and must remain readable without granting write access.
    pub fn read_only_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.read_only_dirs.push(dir.into());
        self
    }

    /// Adds a read-only directory bind mount for `bwrap` (for example, a trusted
    /// pre-agent gitdir/commondir located under `/tmp`). Credential directories
    /// and files are rejected fail-closed.
    pub fn ro_bind(mut self, dir: impl Into<PathBuf>) -> Self {
        self.ro_binds.push(dir.into());
        self
    }

    /// Maps a validated read-only host directory to a different target path
    /// inside mount-namespace backends (`bwrap`). Both source and destination
    /// must be free of `..` traversal and disjoint from sensitive credential
    /// and Coranto state paths (except that `src` may equal `worktree_dir`).
    pub fn ro_bind_as(mut self, src: impl Into<PathBuf>, dst: impl Into<PathBuf>) -> Self {
        self.ro_bind_maps.push((src.into(), dst.into()));
        self
    }

    /// Mounts a read-only overlay view of `src` at `dst` inside mount-namespace
    /// backends (`bwrap`), keeping each directory in `preserved_dirs` bound
    /// read-only from its original path even when missing from `src`.
    ///
    /// Both `src`, `dst`, and every preserved/excluded entry are validated to
    /// reject traversal, NUL bytes, symlinks at `preserved_dirs`, and overlaps
    /// with sensitive credential or Coranto state paths.
    pub fn ro_bind_overlay(
        mut self,
        src: impl Into<PathBuf>,
        dst: impl Into<PathBuf>,
        preserved_dirs: impl IntoIterator<Item = PathBuf>,
        excluded_names: impl IntoIterator<Item = String>,
    ) -> Self {
        self.ro_overlays.push(RoOverlayBind {
            src: src.into(),
            dst: dst.into(),
            preserved_dirs: preserved_dirs.into_iter().collect(),
            excluded_names: excluded_names.into_iter().collect(),
        });
        self
    }

    /// Stable paths let compiler caches compare identical inputs across
    /// checkouts. Source remains read-only and only the scratch area is writable.
    pub fn isolated_build_layout(mut self) -> Self {
        self.build_layout = true;
        self.read_only_worktree = true;
        self.config.unshare_net = true;
        if !cfg!(target_os = "macos") && self.config.preference != BackendPreference::Disabled {
            self.config.preference = BackendPreference::BwrapOnly;
        }
        self.precomputed_probe = None;
        self
    }

    /// Uses a caller-managed temporary directory instead of allocating a fresh one.
    pub fn temp_dir(mut self, temp_dir: impl Into<PathBuf>) -> Self {
        self.temp_dir = Some(temp_dir.into());
        self
    }

    /// Sets the working directory inside `worktree_dir` or `temp_dir`.
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Supplies a pre-built sanitized environment snapshot (otherwise captures current env).
    pub fn env(mut self, env: SanitizedEnv) -> Self {
        self.env = Some(env);
        self
    }

    /// Validates paths, probes sandbox backends (failing closed if unavailable),
    /// allocates an isolated temp directory (if none was supplied), creates a
    /// read-only empty mask file for `bwrap` credential file masking, and wraps
    /// `program` + `args` into a [`PreparedSandbox`].
    pub fn prepare(
        self,
        program: impl Into<OsString>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Result<PreparedSandbox, SandboxError> {
        let probe = match self.precomputed_probe {
            Some(probe) => probe,
            None => probe_sandbox(&self.config),
        };
        let backend = probe.require_backend()?.clone();

        let roots = SensitivePathRoots {
            home_dir: self.config.home_dir.as_deref(),
            coranto_home: self.config.coranto_home.as_deref(),
            xdg_config_home: self.config.xdg_config_home.as_deref(),
            xdg_runtime_dir: self.config.xdg_runtime_dir.as_deref(),
        };

        let (canon_wt_root, canon_wt) =
            validate_worktree_dir_with_roots(&self.wt_root, &self.worktree_dir, roots)?;

        let (owned_temp, temp_path) = match self.temp_dir {
            Some(explicit) => {
                let canon = validate_temp_dir_with_roots(&explicit, roots)?;
                (None, canon)
            }
            None => {
                let created = tempfile::Builder::new().prefix("coranto-sbx-").tempdir()?;
                let canon = validate_temp_dir_with_roots(created.path(), roots)?;
                (Some(created), canon)
            }
        };

        if self.build_layout
            && (temp_path.starts_with(&canon_wt) || canon_wt.starts_with(&temp_path))
        {
            return Err(SandboxError::InvalidCwd {
                path: temp_path,
                reason: "isolated build output overlaps the source".into(),
            });
        }
        let mut canon_read_only_dirs = Vec::with_capacity(self.read_only_dirs.len());
        for dir in self.read_only_dirs {
            let canon = validate_temp_dir_with_roots(&dir, roots)?;
            if !canon_read_only_dirs.contains(&canon) {
                canon_read_only_dirs.push(canon);
            }
        }

        for name in &self.worktree_excluded_names {
            if !validate_plain_entry_name(name) {
                return Err(SandboxError::InvalidWorktreePath {
                    path: canon_wt.join(name),
                    reason: "excluded worktree entry must be a plain file name".to_owned(),
                });
            }
        }
        if !self.worktree_excluded_names.is_empty() && !self.read_only_worktree {
            return Err(SandboxError::InvalidWorktreePath {
                path: canon_wt.clone(),
                reason: "worktree_excluded_names requires read_only_worktree(true)".to_owned(),
            });
        }

        let canon_cwd = validate_cwd(self.cwd.as_deref(), &canon_wt, &temp_path)?;
        let validated = ValidatedSandboxPaths {
            wt_root: canon_wt_root,
            worktree_dir: canon_wt,
            temp_dir: temp_path.clone(),
            cwd: canon_cwd,
        };

        let mut sanitized_env = self.env.unwrap_or_else(SanitizedEnv::from_current_env);
        // Python forkserver and similar tools create AF_UNIX sockets under
        // TMPDIR. The host cache path alone can exceed sockaddr_un.sun_path.
        // This alias binds the same validated scratch directory inside bwrap.
        sanitized_env.enforce_invariants(
            if self.build_layout && matches!(backend, SandboxBackend::Bwrap { .. }) {
                std::path::Path::new("/tmp/coranto-out")
            } else {
                &temp_path
            },
        );

        let program_os = program.into();
        let args_os: Vec<OsString> = args.into_iter().map(Into::into).collect();

        let sensitive = discover_sensitive_paths_with_roots(roots);
        let mut extra_ro_binds = Vec::new();
        for dir in &self.ro_binds {
            let canon = fs::canonicalize(dir).map_err(|err| SandboxError::InvalidCwd {
                path: dir.clone(),
                reason: format!("failed to canonicalize read-only bind directory: {err}"),
            })?;
            if !canon.is_dir() {
                return Err(SandboxError::InvalidCwd {
                    path: canon,
                    reason: "read-only bind target must be a directory".to_owned(),
                });
            }
            let overlaps_sensitive = sensitive
                .dirs
                .iter()
                .chain(sensitive.coranto_homes.iter())
                .any(|s| canon.starts_with(s) || s.starts_with(&canon))
                || sensitive.files.iter().any(|f| f.starts_with(&canon));
            if overlaps_sensitive {
                return Err(SandboxError::InvalidCwd {
                    path: canon,
                    reason: "read-only bind overlaps sensitive credential path".to_owned(),
                });
            }
            extra_ro_binds.push(canon);
        }

        let mut extra_ro_bind_maps = Vec::with_capacity(self.ro_bind_maps.len());
        for (src, dst) in &self.ro_bind_maps {
            if src.as_os_str().as_encoded_bytes().contains(&0)
                || dst.as_os_str().as_encoded_bytes().contains(&0)
                || src
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || dst
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || !dst.is_absolute()
                || dst == std::path::Path::new("/")
            {
                return Err(SandboxError::InvalidCwd {
                    path: dst.clone(),
                    reason: "read-only bind mapping must use clean absolute paths".to_owned(),
                });
            }
            let canon_src = fs::canonicalize(src).map_err(|err| SandboxError::InvalidCwd {
                path: src.clone(),
                reason: format!("failed to canonicalize read-only bind source: {err}"),
            })?;
            if !canon_src.is_dir() {
                return Err(SandboxError::InvalidCwd {
                    path: canon_src,
                    reason: "read-only bind source must be a directory".to_owned(),
                });
            }
            let src_is_worktree = canon_src == validated.worktree_dir;
            let src_overlaps_sensitive = sensitive
                .dirs
                .iter()
                .any(|s| canon_src.starts_with(s) || s.starts_with(&canon_src))
                || (!src_is_worktree
                    && sensitive
                        .coranto_homes
                        .iter()
                        .any(|s| canon_src.starts_with(s) || s.starts_with(&canon_src)))
                || sensitive.files.iter().any(|f| f.starts_with(&canon_src));
            if src_overlaps_sensitive {
                return Err(SandboxError::InvalidCwd {
                    path: canon_src,
                    reason: "read-only bind source overlaps sensitive credential path".to_owned(),
                });
            }
            let check_dst = fs::canonicalize(dst).unwrap_or_else(|_| dst.clone());
            let dst_overlaps_sensitive = sensitive
                .dirs
                .iter()
                .chain(sensitive.coranto_homes.iter())
                .any(|s| {
                    dst.starts_with(s)
                        || s.starts_with(dst)
                        || check_dst.starts_with(s)
                        || s.starts_with(&check_dst)
                })
                || sensitive
                    .files
                    .iter()
                    .any(|f| f.starts_with(dst) || f.starts_with(&check_dst));
            if dst_overlaps_sensitive {
                return Err(SandboxError::InvalidCwd {
                    path: dst.clone(),
                    reason: "read-only bind destination overlaps sensitive credential path"
                        .to_owned(),
                });
            }
            extra_ro_bind_maps.push((canon_src, dst.clone()));
        }

        let mut extra_ro_overlays = Vec::with_capacity(self.ro_overlays.len());
        for overlay in &self.ro_overlays {
            let src = &overlay.src;
            let dst = &overlay.dst;
            if src.as_os_str().as_encoded_bytes().contains(&0)
                || dst.as_os_str().as_encoded_bytes().contains(&0)
                || src
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || dst
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                || !dst.is_absolute()
                || dst == std::path::Path::new("/")
            {
                return Err(SandboxError::InvalidCwd {
                    path: dst.clone(),
                    reason: "read-only overlay bind must use clean absolute paths".to_owned(),
                });
            }
            let canon_src = fs::canonicalize(src).map_err(|err| SandboxError::InvalidCwd {
                path: src.clone(),
                reason: format!("failed to canonicalize read-only overlay source: {err}"),
            })?;
            if !canon_src.is_dir() {
                return Err(SandboxError::InvalidCwd {
                    path: canon_src,
                    reason: "read-only overlay source must be a directory".to_owned(),
                });
            }
            // Fail closed if the overlay source directory cannot be enumerated.
            fs::read_dir(&canon_src).map_err(|err| SandboxError::InvalidCwd {
                path: canon_src.clone(),
                reason: format!("failed to read read-only overlay source directory: {err}"),
            })?;
            let src_is_worktree = canon_src == validated.worktree_dir;
            let src_overlaps_sensitive = sensitive
                .dirs
                .iter()
                .any(|s| canon_src.starts_with(s) || s.starts_with(&canon_src))
                || (!src_is_worktree
                    && sensitive
                        .coranto_homes
                        .iter()
                        .any(|s| canon_src.starts_with(s) || s.starts_with(&canon_src)))
                || sensitive.files.iter().any(|f| f.starts_with(&canon_src));
            if src_overlaps_sensitive {
                return Err(SandboxError::InvalidCwd {
                    path: canon_src,
                    reason: "read-only overlay source overlaps sensitive credential path"
                        .to_owned(),
                });
            }
            let check_dst = fs::canonicalize(dst).unwrap_or_else(|_| dst.clone());
            let dst_overlaps_sensitive = sensitive
                .dirs
                .iter()
                .chain(sensitive.coranto_homes.iter())
                .any(|s| {
                    dst.starts_with(s)
                        || s.starts_with(dst)
                        || check_dst.starts_with(s)
                        || s.starts_with(&check_dst)
                })
                || sensitive
                    .files
                    .iter()
                    .any(|f| f.starts_with(dst) || f.starts_with(&check_dst));
            if dst_overlaps_sensitive {
                return Err(SandboxError::InvalidCwd {
                    path: dst.clone(),
                    reason: "read-only overlay destination overlaps sensitive credential path"
                        .to_owned(),
                });
            }
            let mut preserved_dirs = Vec::with_capacity(overlay.preserved_dirs.len());
            for preserved in &overlay.preserved_dirs {
                if preserved.as_os_str().as_encoded_bytes().contains(&0)
                    || preserved
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                    || !preserved.is_absolute()
                    || !preserved.starts_with(dst)
                    || preserved == dst
                {
                    return Err(SandboxError::InvalidCwd {
                        path: preserved.clone(),
                        reason: "preserved overlay directory must be strictly inside destination"
                            .to_owned(),
                    });
                }
                let meta =
                    fs::symlink_metadata(preserved).map_err(|err| SandboxError::InvalidCwd {
                        path: preserved.clone(),
                        reason: format!("preserved overlay directory inaccessible: {err}"),
                    })?;
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(SandboxError::InvalidCwd {
                        path: preserved.clone(),
                        reason: "preserved overlay path must be a real directory".to_owned(),
                    });
                }
                let canon_p =
                    fs::canonicalize(preserved).map_err(|err| SandboxError::InvalidCwd {
                        path: preserved.clone(),
                        reason: format!("failed to canonicalize preserved directory: {err}"),
                    })?;
                let p_overlaps_sensitive = sensitive
                    .dirs
                    .iter()
                    .chain(sensitive.coranto_homes.iter())
                    .any(|s| {
                        preserved.starts_with(s)
                            || s.starts_with(preserved)
                            || canon_p.starts_with(s)
                            || s.starts_with(&canon_p)
                    })
                    || sensitive
                        .files
                        .iter()
                        .any(|f| f.starts_with(preserved) || f.starts_with(&canon_p));
                if p_overlaps_sensitive {
                    return Err(SandboxError::InvalidCwd {
                        path: preserved.clone(),
                        reason: "preserved overlay directory overlaps sensitive credential path"
                            .to_owned(),
                    });
                }
                preserved_dirs.push(preserved.clone());
            }
            for name in &overlay.excluded_names {
                if !validate_plain_entry_name(name) {
                    return Err(SandboxError::InvalidCwd {
                        path: dst.join(name),
                        reason: "excluded overlay entry must be a plain file name".to_owned(),
                    });
                }
            }
            extra_ro_overlays.push(RoOverlayBind {
                src: canon_src,
                dst: dst.clone(),
                preserved_dirs,
                excluded_names: overlay.excluded_names.clone(),
            });
        }

        // Cross-path remapping requires a mount-namespace backend (`bwrap`).
        // Fail closed on backends that cannot remap paths instead of silently
        // reading the wrong host directory.
        let needs_path_remapping = extra_ro_bind_maps.iter().any(|(src, dst)| src != dst)
            || extra_ro_overlays.iter().any(|o| o.src != o.dst);
        if needs_path_remapping && !matches!(backend, SandboxBackend::Bwrap { .. }) {
            return Err(SandboxError::Unavailable {
                reason: format!(
                    "sandbox backend `{}` does not support read-only path remapping",
                    backend.kind().as_str()
                ),
                diagnostics: Box::new(probe.diagnostics),
            });
        }

        let (cli_spec, owned_mask_file) = match &backend {
            #[cfg(target_os = "macos")]
            SandboxBackend::Seatbelt => {
                canon_read_only_dirs.extend(extra_ro_binds);
                for overlay in &extra_ro_overlays {
                    for preserved in &overlay.preserved_dirs {
                        if let Ok(canon_p) = fs::canonicalize(preserved) {
                            if !canon_read_only_dirs.contains(&canon_p) {
                                canon_read_only_dirs.push(canon_p);
                            }
                        }
                    }
                }
                let spec = seatbelt::Invocation {
                    paths: &validated,
                    sensitive: &sensitive,
                    read_only_dirs: &canon_read_only_dirs,
                    read_only: self.read_only_worktree,
                    minimal_ro_root: self.minimal_ro_root,
                    worktree_excluded_names: &self.worktree_excluded_names,
                    offline: self.config.unshare_net,
                    build_layout: self.build_layout,
                }
                .prepare(&sanitized_env, program_os, args_os);
                (spec, None)
            }
            SandboxBackend::Bwrap { bwrap_bin, .. } => {
                let mask_file = if sensitive.files.is_empty() {
                    None
                } else {
                    Some(create_empty_ro_mask_file(
                        &validated.worktree_dir,
                        &validated.temp_dir,
                    )?)
                };
                let spec = bwrap::build_bwrap_cli_spec(&bwrap::BwrapInvocation {
                    bwrap_bin,
                    paths: &validated,
                    sensitive: &sensitive,
                    mask_file: mask_file.as_ref().map(NamedTempFile::path),
                    sanitized_env: &sanitized_env,
                    unshare_net: self.config.unshare_net,
                    read_only_worktree: self.read_only_worktree,
                    minimal_ro_root: self.minimal_ro_root,
                    worktree_excluded_names: &self.worktree_excluded_names,
                    read_only_dirs: &canon_read_only_dirs,
                    extra_ro_binds: &extra_ro_binds,
                    extra_ro_bind_maps: &extra_ro_bind_maps,
                    extra_ro_overlays: &extra_ro_overlays,
                    build_layout: self.build_layout,
                    program: &program_os,
                    args: &args_os,
                });
                (spec, mask_file)
            }
            SandboxBackend::Landlock { helper_bin, .. } => {
                let effective_minimal =
                    self.minimal_ro_root || !self.worktree_excluded_names.is_empty();
                let spec = landlock::build_landlock_cli_spec_full(
                    helper_bin,
                    &validated,
                    &sanitized_env,
                    self.read_only_worktree,
                    self.config.unshare_net,
                    effective_minimal,
                    &canon_read_only_dirs,
                    &self.worktree_excluded_names,
                    &program_os,
                    &args_os,
                );
                (spec, None)
            }
        };

        Ok(PreparedSandbox {
            cli_spec,
            paths: validated,
            backend_kind: backend.kind(),
            diagnostics: probe.diagnostics,
            stripped_env_keys: sanitized_env.stripped_keys().clone(),
            _temp_dir: owned_temp,
            _mask_file: owned_mask_file,
        })
    }

    /// Convenience wrapper around [`Self::prepare`] for wrapping an existing [`CliSpec`].
    ///
    /// Preserves `stdin`, `timeout`, `kill_grace`, and `max_output_bytes` from
    /// `inner` while replacing its environment with the strictly sanitized allowlist.
    pub fn wrap_cli_spec(self, inner: &CliSpec) -> Result<PreparedSandbox, SandboxError> {
        let base_env = self
            .env
            .clone()
            .unwrap_or_else(SanitizedEnv::from_current_env);
        let base_stripped = base_env.stripped_keys().clone();
        let mut env = if inner.env_clear {
            let mut cleared =
                SanitizedEnv::from_pairs(inner.env_set.iter().map(|(k, v)| (k.clone(), v.clone())));
            cleared.merge_stripped_keys(base_stripped);
            cleared
        } else {
            let mut merged = base_env;
            for key in &inner.env_remove {
                merged.remove(key);
            }
            for (key, value) in &inner.env_set {
                merged.insert(key.clone(), value.clone());
            }
            merged
        };
        for key in &inner.env_remove {
            if is_sensitive_env_key(key) {
                env.merge_stripped_keys([key.to_string_lossy().into_owned()]);
            }
        }
        let mut builder = self.env(env);
        if let Some(cwd) = &inner.cwd {
            builder = builder.cwd(cwd.clone());
        }
        // `extra_ro_binds` were already preserved inside `self.ro_binds` via `self.env(env)`.
        let mut prepared = builder.prepare(inner.program.clone(), inner.args.clone())?;
        prepared.cli_spec.stdin = inner.stdin.clone();
        prepared.cli_spec.timeout = inner.timeout;
        prepared.cli_spec.kill_grace = inner.kill_grace;
        prepared.cli_spec.max_output_bytes = inner.max_output_bytes;
        Ok(prepared)
    }
}

/// A sandboxed command ready to execute via [`coranto_cli::CliRunner`].
///
/// Hold this value until the spawned process has finished so any allocated
/// temporary directory and read-only mask file stay alive during execution.
#[derive(Debug)]
pub struct PreparedSandbox {
    pub cli_spec: CliSpec,
    pub paths: ValidatedSandboxPaths,
    pub backend_kind: SandboxBackendKind,
    pub diagnostics: SandboxDiagnosticsDto,
    pub stripped_env_keys: std::collections::BTreeSet<String>,
    _temp_dir: Option<TempDir>,
    _mask_file: Option<NamedTempFile>,
}

fn create_empty_ro_mask_file(
    worktree_dir: &std::path::Path,
    temp_dir: &std::path::Path,
) -> Result<NamedTempFile, SandboxError> {
    // Choose a host parent directory strictly outside both RW bind targets so
    // the sandboxed child cannot `chmod` + overwrite its own mask backing file
    // even if the parent process's `TMPDIR` equals `temp_dir`.
    let mut candidates = vec![std::env::temp_dir()];
    if let Some(parent) = temp_dir.parent() {
        candidates.push(parent.to_path_buf());
    }
    candidates.push(PathBuf::from("/tmp"));
    candidates.push(PathBuf::from("/var/tmp"));
    candidates.push(PathBuf::from("/dev/shm"));

    let mut chosen = None;
    for dir in candidates {
        if let Ok(canon) = fs::canonicalize(&dir) {
            if canon.is_dir() && !canon.starts_with(worktree_dir) && !canon.starts_with(temp_dir) {
                chosen = Some(canon);
                break;
            }
        }
    }

    let parent = chosen.ok_or_else(|| {
        SandboxError::Io(std::io::Error::other(
            "failed to locate a mask file directory outside worktree_dir and temp_dir",
        ))
    })?;

    let file = NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o444);
        fs::set_permissions(file.path(), perms)?;
    }
    Ok(file)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn run_bounded(
    mut cmd: std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    use std::{process::Stdio, time::Instant};
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|err| format!("spawn failed: {err}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|err| format!("wait_with_output failed: {err}"));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {timeout:?}"));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(format!("try_wait failed: {err}")),
        }
    }
}
