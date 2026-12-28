use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use coranto_cli::{CliRunner, CliSpec, DEFAULT_KILL_GRACE};
use tokio_util::sync::CancellationToken;

use crate::error::MailError;

const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(60);

/// Configuration for the strictly read-only `lei` CLI client.
#[derive(Debug, Clone)]
pub struct LeiConfig {
    pub bin: PathBuf,
    pub timeout: Duration,
    pub kill_grace: Duration,
}

impl Default for LeiConfig {
    fn default() -> Self {
        Self {
            bin: PathBuf::from("lei"),
            timeout: DEFAULT_CLI_TIMEOUT,
            kill_grace: DEFAULT_KILL_GRACE,
        }
    }
}

/// Strictly read-only wrapper around system `lei q`.
///
/// Always passes `--no-import-remote --no-save` so queries never mutate the
/// user's local `lei/store` or saved searches. Outbound or mutating mail
/// commands are intentionally absent from this crate.
#[derive(Debug, Clone)]
pub struct LeiClient {
    runner: CliRunner,
    config: LeiConfig,
}

impl LeiClient {
    pub fn new(runner: CliRunner, config: LeiConfig) -> Self {
        Self { runner, config }
    }

    /// Runs `lei q --no-import-remote --no-save -f mboxrd --threads -- <query>`
    /// and returns raw mboxrd bytes.
    pub async fn query_mbox(
        &self,
        query: &str,
        cancel: CancellationToken,
    ) -> Result<Vec<u8>, MailError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(MailError::InvalidInput(
                "lei query must not be empty".to_owned(),
            ));
        }

        let spec = CliSpec::new(&self.config.bin)
            .args([
                "q",
                "--no-import-remote",
                "--no-save",
                "-f",
                "mboxrd",
                "--threads",
                "--",
                trimmed,
            ])
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);

        let output = self.runner.run_checked_with_cancel(&spec, cancel).await?;
        Ok(output.stdout)
    }
}

/// Configuration for the strictly read-only `b4 mbox` CLI client.
#[derive(Debug, Clone)]
pub struct B4Config {
    pub bin: PathBuf,
    pub timeout: Duration,
    pub kill_grace: Duration,
}

impl Default for B4Config {
    fn default() -> Self {
        Self {
            bin: PathBuf::from("b4"),
            timeout: DEFAULT_CLI_TIMEOUT,
            kill_grace: DEFAULT_KILL_GRACE,
        }
    }
}

/// Strictly read-only wrapper around system `b4 mbox -o <tempdir>`.
///
/// Output is always written to a fresh temporary directory that is automatically
/// removed when `fetch_mbox` returns, never touching the user's working tree.
#[derive(Debug, Clone)]
pub struct B4Client {
    runner: CliRunner,
    config: B4Config,
}

impl B4Client {
    pub fn new(runner: CliRunner, config: B4Config) -> Self {
        Self { runner, config }
    }

    /// Fetches a thread or patch series into an ephemeral temp directory via
    /// `b4 mbox -o <tempdir> -- <message_id_or_url>` and returns its mbox bytes.
    ///
    /// Rejects symlinks and non-regular files in the temporary output directory,
    /// propagating any directory read errors explicitly.
    pub async fn fetch_mbox(
        &self,
        message_id_or_url: &str,
        cancel: CancellationToken,
    ) -> Result<Vec<u8>, MailError> {
        let target = message_id_or_url.trim();
        if target.is_empty() {
            return Err(MailError::InvalidInput(
                "b4 mbox target must not be empty".to_owned(),
            ));
        }
        if target.starts_with('-') {
            return Err(MailError::InvalidInput(format!(
                "b4 mbox target `{target}` must not start with '-'"
            )));
        }

        let temp_dir = tempfile::tempdir()?;
        let spec = CliSpec::new(&self.config.bin)
            .arg("mbox")
            .arg("-o")
            .arg(temp_dir.path())
            .arg("--")
            .arg(target)
            .timeout(self.config.timeout)
            .kill_grace(self.config.kill_grace);

        self.runner.run_checked_with_cancel(&spec, cancel).await?;

        let mut files: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(temp_dir.path())? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(MailError::InvalidInput(format!(
                    "refusing to read symlink `{}` from b4 output directory",
                    path.display()
                )));
            }
            if meta.is_dir() {
                continue;
            }
            if !meta.file_type().is_file() {
                return Err(MailError::InvalidInput(format!(
                    "refusing to read non-regular file `{}` from b4 output directory",
                    path.display()
                )));
            }
            let is_mbox = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("mbx") || ext.eq_ignore_ascii_case("mbox")
                });
            if is_mbox {
                files.push(path);
            }
        }
        files.sort();

        if files.is_empty() {
            return Err(MailError::EmptyB4Output);
        }

        let mut combined = Vec::new();
        for (idx, file) in files.iter().enumerate() {
            if idx > 0 && !combined.ends_with(b"\n\n") {
                if !combined.ends_with(b"\n") {
                    combined.push(b'\n');
                }
                combined.push(b'\n');
            }
            combined.extend_from_slice(&fs::read(file)?);
        }
        Ok(combined)
    }
}
