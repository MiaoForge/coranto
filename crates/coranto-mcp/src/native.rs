//! Transfer only native session state between fresh isolated provider processes.
//! Do not retain CODEX_HOME, auth/config links, logs, or MCP launch configuration.
use std::fs;
use std::path::{Path, PathBuf};

use coranto_core::AgentProviderChoice;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "coranto-native-";

#[derive(Serialize, Deserialize)]
pub struct NativeSession {
    pub(crate) id: String,
    cache: String,
    cwd: Option<PathBuf>,
    provider: AgentProviderChoice,
}

fn directory(root: &Path, provider: AgentProviderChoice) -> Option<PathBuf> {
    let dir = match provider {
        AgentProviderChoice::Codex => root.join("codex"),
        AgentProviderChoice::Omp => root.join("omp"),
        _ => return None,
    };
    fs::symlink_metadata(&dir)
        .ok()?
        .is_dir()
        .then(|| dir.join("sessions"))
}

impl NativeSession {
    pub(crate) fn save(
        root: &Path,
        provider: AgentProviderChoice,
        cwd: Option<PathBuf>,
        id: String,
    ) -> Option<Self> {
        if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
            return None;
        }
        let source = directory(root, provider)?;
        if !fs::symlink_metadata(&source).ok()?.is_dir() {
            return None;
        }
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder.prefix(PREFIX).rand_bytes(24).tempdir().ok()?;
        // Rename, never traverse or deserialize provider-written files.
        fs::rename(source, dir.path().join("sessions")).ok()?;
        let cache = dir.keep().file_name()?.to_str()?.to_owned();
        Some(Self {
            id,
            cache,
            cwd,
            provider,
        })
    }

    pub(crate) fn restore(
        &self,
        root: &Path,
        provider: AgentProviderChoice,
        cwd: Option<&Path>,
    ) -> Option<()> {
        if provider != self.provider
            || self.cwd.as_deref() != cwd
            || !self
                .cache
                .strip_prefix(PREFIX)
                .is_some_and(|s| s.len() == 24 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            return None;
        }
        let dir = std::env::temp_dir().join(&self.cache);
        let meta = fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != fs::metadata(root).ok()?.uid() || meta.mode() & 0o077 != 0 {
                return None;
            }
        }
        let source = dir.join("sessions");
        if !fs::symlink_metadata(&source).ok()?.is_dir() {
            return None;
        }
        // Single consumer: branching from a historical turn cannot pick up later turns.
        fs::rename(source, directory(root, provider)?).ok()?;
        let _ = fs::remove_dir(dir);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_store_transfers_only_sessions_once_and_checks_scope() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        for dir in [&a, &b] {
            fs::create_dir(dir.path().join("codex")).unwrap();
        }
        fs::create_dir(a.path().join("codex/sessions")).unwrap();
        fs::write(a.path().join("codex/config.toml"), "settings").unwrap();
        let provider = AgentProviderChoice::Codex;
        let s = NativeSession::save(a.path(), provider, None, "native-1".into()).unwrap();
        assert!(s
            .restore(b.path(), provider, Some(Path::new("/wt")))
            .is_none());
        assert!(s
            .restore(b.path(), AgentProviderChoice::Omp, None)
            .is_none());
        assert!(s.restore(b.path(), provider, None).is_some());
        assert!(b.path().join("codex/sessions").is_dir());
        assert!(!b.path().join("codex/config.toml").exists());
        assert!(s.restore(b.path(), provider, None).is_none());
    }
}
