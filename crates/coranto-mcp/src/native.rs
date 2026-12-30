//! Transfer only native session state between fresh isolated provider processes.
//! Do not retain CODEX_HOME, auth/config links, logs, or MCP launch configuration.
use std::fs;
use std::path::{Path, PathBuf};

use coranto_core::AgentProviderChoice;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "coranto-native-";

#[derive(Clone, Serialize, Deserialize)]
pub struct NativeSession {
    pub(crate) id: String,
    cache: String,
    #[serde(default)]
    persistent: bool,
    #[serde(default)]
    usage_indexed: bool,
    #[serde(skip)]
    home: Option<PathBuf>,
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
            persistent: false,
            usage_indexed: false,
            home: None,
            cwd,
            provider,
        })
    }

    pub fn session_id(&self) -> &str {
        &self.id
    }

    pub fn mark_usage_indexed(&mut self) {
        self.usage_indexed = true;
    }

    pub fn provider_name(&self) -> &'static str {
        match self.provider {
            AgentProviderChoice::Codex => "codex",
            AgentProviderChoice::Omp => "omp",
            _ => "unsupported",
        }
    }

    pub fn with_home(mut self, home: Option<PathBuf>) -> Self {
        self.home = home;
        self
    }

    fn validate_key(&self) -> Option<()> {
        self.cache
            .strip_prefix(PREFIX)
            .filter(|s| s.len() == 24 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
            .map(|_| ())
    }

    fn store(&self, home: &Path) -> std::io::Result<PathBuf> {
        self.validate_key()
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        let provider = match self.provider {
            AgentProviderChoice::Codex => "codex",
            AgentProviderChoice::Omp => "omp",
            _ => return Err(std::io::ErrorKind::Unsupported.into()),
        };
        let mut path = home.to_owned();
        for part in ["agents", provider, "sessions"] {
            path.push(part);
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
            private_dir(&path, home)?;
        }
        Ok(path)
    }

    /// Only daemon-created handles may select a source. The archive is an
    /// immutable snapshot, never mounted in a provider process.
    pub fn persist(&mut self, home: &Path) -> std::io::Result<PathBuf> {
        let store = self.store(home)?;
        let target = store.join(&self.cache);
        if !self.persistent && !target.try_exists()? {
            let source = std::env::temp_dir().join(&self.cache);
            private_dir(&source, home)?;
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let stage = builder.prefix(".saving-").tempdir_in(&store)?;
            copy_sessions(&source.join("sessions"), stage.path(), 0, &mut 10000)?;
            fs::rename(stage.path(), &target)?;
        }
        private_dir(&target, home)?;
        self.persistent = true;
        Ok(target)
    }

    /// Call only after SQLite committed the durable handle.
    pub fn remove_staging(&self, home: &Path) {
        if self.persistent && self.validate_key().is_some() {
            let source = std::env::temp_dir().join(&self.cache);
            if private_dir(&source, home).is_ok() {
                let _ = fs::remove_dir_all(source);
            }
        }
    }
    pub(crate) fn restore(
        &self,
        root: &Path,
        provider: AgentProviderChoice,
        cwd: Option<&Path>,
    ) -> Option<()> {
        if provider != self.provider || self.cwd.as_deref() != cwd {
            return None;
        }
        self.validate_key()?;
        if self.persistent {
            let home = self.home.as_deref()?;
            let source = self.store(home).ok()?.join(&self.cache);
            private_dir(&source, home).ok()?;
            let stage = tempfile::tempdir_in(root).ok()?;
            copy_sessions(&source, stage.path(), 0, &mut 10000).ok()?;
            return fs::rename(stage.path(), directory(root, provider)?).ok();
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

fn private_dir(path: &Path, owner: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != fs::metadata(owner)?.uid() || meta.mode() & 0o077 != 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

// Runtime and durable state may live on different filesystems. Copy regular
// JSONL files only, after the provider process group has shut down.
fn copy_sessions(src: &Path, dst: &Path, depth: usize, budget: &mut usize) -> std::io::Result<()> {
    if depth > 6 || !fs::symlink_metadata(src)?.is_dir() {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    for entry in fs::read_dir(src)? {
        *budget = budget
            .checked_sub(1)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        let entry = entry?;
        let path = entry.path();
        let out = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            fs::create_dir(&out)?;
            copy_sessions(&path, &out, depth + 1, budget)?;
        } else if meta.is_file() && path.extension().is_some_and(|v| v == "jsonl") {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    continue;
                }
            }
            let mut input = fs::File::open(&path)?;
            let mut output = fs::File::create_new(out)?;
            std::io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_persistent_restore_is_private_and_non_destructive() {
        let home = tempfile::tempdir().unwrap();
        let a = tempfile::tempdir().unwrap();
        let src = a.path().join("codex/sessions");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("turn.jsonl"), "{}").unwrap();
        fs::write(src.join("auth.json"), "ignored").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(src.join("auth.json"), src.join("link.jsonl")).unwrap();
        let p = AgentProviderChoice::Codex;
        let mut session = NativeSession::save(a.path(), p, None, "id".into()).unwrap();
        let path = session.persist(home.path()).unwrap();
        session.remove_staging(home.path());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
        for _ in 0..2 {
            let b = tempfile::tempdir().unwrap();
            fs::create_dir(b.path().join("codex")).unwrap();
            let restored: NativeSession =
                serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
            restored
                .with_home(Some(home.path().to_owned()))
                .restore(b.path(), p, None)
                .unwrap();
            assert_eq!(
                fs::read(b.path().join("codex/sessions/turn.jsonl")).unwrap(),
                b"{}"
            );
        }
    }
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
