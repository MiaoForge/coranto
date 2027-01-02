use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use coranto_acp::{
    AcpError, SandboxBackend as AcpSandboxBackend, SandboxProof, SandboxWrapper, SandboxedCommand,
};
use coranto_core::SandboxBackendKind;
use coranto_ensemble::EnsembleProviderError;
use coranto_sandbox::{
    probe_sandbox_cached, PreparedSandbox, SandboxConfig, SandboxProbe, SandboxSpec,
};
use tempfile::TempDir;

/// Owned RAII guard moved into `SandboxedCommand::guard` so the prepared
/// sandbox (RO mask file) and its isolated temp directory remain alive until
/// after the ACP child process group has been terminated and reaped.
pub(super) struct SandboxLifetimeGuard {
    _prepared: PreparedSandbox,
    _temp_dir: Arc<TempDir>,
}

/// Bridges `coranto-sandbox` (Seatbelt, `bwrap` or Landlock) into `coranto-acp::SandboxWrapper`
/// while moving the allocated temp directory and RO credential mask file into
/// `SandboxedCommand::guard` so they stay alive until the child process group is reaped.
pub(crate) struct CorantoSandboxWrapper {
    config: SandboxConfig,
    wt_root: PathBuf,
    temp_dir: Arc<TempDir>,
    canon_temp: PathBuf,
    backend: AcpSandboxBackend,
    probe: SandboxProbe,
    read_only_worktree: bool,
    writable_worktree: Option<PathBuf>,
}

pub(super) fn tmp_program_parent_ro_bind(program: &OsStr, worktree: &Path) -> Option<PathBuf> {
    let path = Path::new(program);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let parent = path.parent()?;
    let tmp_root = Path::new("/tmp");
    if !tmp_root.is_dir() {
        return None;
    }
    let canon_tmp = std::fs::canonicalize(tmp_root).ok()?;
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    if !canon_parent.is_dir()
        || !canon_parent.starts_with(&canon_tmp)
        || canon_parent == canon_tmp
        || canon_parent.starts_with(worktree)
        || worktree.starts_with(&canon_parent)
    {
        return None;
    }
    Some(canon_parent)
}

impl CorantoSandboxWrapper {
    pub(crate) fn runtime_dir(&self) -> Arc<TempDir> {
        self.temp_dir.clone()
    }

    pub(crate) async fn try_new_async(
        config: SandboxConfig,
        wt_root: PathBuf,
    ) -> Result<Self, EnsembleProviderError> {
        Self::try_new_with_mode(config, wt_root, true, None).await
    }

    pub(crate) async fn try_new_with_mode(
        config: SandboxConfig,
        wt_root: PathBuf,
        read_only_worktree: bool,
        writable_worktree: Option<PathBuf>,
    ) -> Result<Self, EnsembleProviderError> {
        let probe_cfg = config.clone();
        let probe = tokio::task::spawn_blocking(move || probe_sandbox_cached(&probe_cfg))
            .await
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!("sandbox probe task failed: {err}"))
            })?;
        let backend = match probe.diagnostics.backend {
            SandboxBackendKind::Seatbelt => AcpSandboxBackend::Seatbelt,
            SandboxBackendKind::Bwrap => AcpSandboxBackend::Bubblewrap,
            SandboxBackendKind::Landlock => AcpSandboxBackend::Landlock,
            SandboxBackendKind::Unavailable => {
                let reason = probe
                    .diagnostics
                    .unavailable_reason
                    .unwrap_or_else(|| "no supported OS sandbox is available".to_owned());
                return Err(EnsembleProviderError::Unavailable(format!(
                    "sandbox unavailable: {reason}"
                )));
            }
        };
        let temp_dir = tempfile::Builder::new()
            .prefix("coranto-acp-")
            .tempdir()
            .map_err(|err| {
                EnsembleProviderError::Unavailable(format!(
                    "failed to allocate isolated sandbox temp dir: {err}"
                ))
            })?;
        let canon_temp = std::fs::canonicalize(temp_dir.path())
            .unwrap_or_else(|_| temp_dir.path().to_path_buf());
        let canon_wt = if read_only_worktree {
            None
        } else {
            writable_worktree.map(|wt| std::fs::canonicalize(&wt).unwrap_or(wt))
        };
        Ok(Self {
            config,
            wt_root,
            temp_dir: Arc::new(temp_dir),
            canon_temp,
            backend,
            probe,
            read_only_worktree,
            writable_worktree: canon_wt,
        })
    }
}

impl SandboxWrapper for CorantoSandboxWrapper {
    fn proof(&self) -> SandboxProof {
        let mut writable_roots = Vec::with_capacity(2);
        if let Some(ref wt) = self.writable_worktree {
            writable_roots.push(wt.clone());
        }
        writable_roots.push(self.canon_temp.clone());
        SandboxProof {
            backend: self.backend,
            writable_roots,
            credentials_stripped: true,
        }
    }

    fn wrap(
        &self,
        program: &OsStr,
        args: &[OsString],
        worktree: &Path,
    ) -> Result<SandboxedCommand, AcpError> {
        let temp_dir = Arc::clone(&self.temp_dir);
        let mut spec = SandboxSpec::new(self.config.clone(), &self.wt_root, worktree)
            .with_probe(self.probe.clone())
            .read_only_worktree(self.read_only_worktree)
            .temp_dir(temp_dir.path())
            .cwd(worktree);
        if self.backend == AcpSandboxBackend::Bubblewrap {
            if let Some(ro_bin_dir) = tmp_program_parent_ro_bind(program, worktree) {
                spec = spec.ro_bind(ro_bin_dir);
            }
        }
        let prepared = spec
            .prepare(program.to_os_string(), args.iter().cloned())
            .map_err(|err| AcpError::ExecutionGateBlocked {
                missing: vec!["sandbox_wrapper".to_owned()],
                reason: err.to_string(),
            })?;

        let mut extra_env_remove: Vec<OsString> = prepared
            .stripped_env_keys
            .iter()
            .map(OsString::from)
            .collect();
        for key in &prepared.cli_spec.env_remove {
            if !extra_env_remove.iter().any(|k| k == key) {
                extra_env_remove.push(key.clone());
            }
        }
        let mut extra_env_set: Vec<(OsString, OsString)> = prepared
            .cli_spec
            .env_set
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        #[cfg(unix)]
        if Path::new(program).file_name() == Some(OsStr::new("codex-acp")) {
            // App Server needs writable state even for ephemeral threads. Only reference
            // the existing read-only login and settings, never copy credential contents.
            let home = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| self.config.home_dir.as_ref().map(|h| h.join(".codex")));
            let runtime = self.canon_temp.join("codex");
            std::fs::create_dir(&runtime)?;
            if let Some(home) = home.filter(|dir| dir.is_absolute()) {
                for name in ["auth.json", "config.toml"] {
                    let source = home.join(name);
                    if source.is_file() {
                        std::os::unix::fs::symlink(source, runtime.join(name))?;
                    }
                }
            }
            extra_env_set.push(("CODEX_HOME".into(), runtime.clone().into_os_string()));
            extra_env_set.push(("CODEX_SQLITE_HOME".into(), runtime.into_os_string()));
        }
        if Path::new(program).file_name() == Some(OsStr::new("omp")) {
            // ACP uses SessionManager.list(cwd) under getAgentDir(), unlike the interactive CLI.
            let runtime = self.canon_temp.join("omp");
            std::fs::create_dir(&runtime)?;
            // Keep sessions and caches private while the sandbox exposes the
            // user's model definitions and selection as read-only inputs.
            #[cfg(unix)]
            if let Some(home) = std::env::var_os("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
                .or_else(|| self.config.home_dir.as_ref().map(|h| h.join(".omp/agent")))
                .filter(|p| p.is_absolute())
            {
                for name in ["config.yml", "models.yml"] {
                    let source = home.join(name);
                    if source.is_file() {
                        std::os::unix::fs::symlink(source, runtime.join(name))?;
                    }
                }
            }
            extra_env_set.push((
                "PI_CODING_AGENT_DIR".into(),
                runtime.clone().into_os_string(),
            ));
            extra_env_set.push((
                "PI_CODING_AGENT_SESSION_DIR".into(),
                runtime.join("sessions").into_os_string(),
            ));
        }
        let command = SandboxedCommand {
            program: prepared.cli_spec.program.clone(),
            args: prepared.cli_spec.args.clone(),
            extra_env_remove,
            env_clear: prepared.cli_spec.env_clear,
            extra_env_set,
            guard: Some(Box::new(SandboxLifetimeGuard {
                _prepared: prepared,
                _temp_dir: temp_dir,
            })),
        };
        Ok(command)
    }
}
