use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coranto_core::{DiagnosticLogBundleDto, LogEntryDto, LogFormat, LogLevel, LogListResponse};
use coranto_guardrail::redact_string_secrets;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer};

use crate::error::DaemonError;
use crate::server::derive_state_dir;

/// Default maximum size of a single rolling JSONL log file (5 MiB).
pub const DEFAULT_MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Default number of rotated log files retained alongside the active file.
pub const DEFAULT_MAX_ROTATED_FILES: usize = 5;
/// Default maximum number of redacted entries retained in the in-memory ring buffer.
pub const DEFAULT_MAX_MEMORY_ENTRIES: usize = 500;
/// Default retention window (in days) for in-memory and rotated log entries.
pub const DEFAULT_LOG_RETENTION_DAYS: u64 = 7;
/// Default retention window (in seconds) for in-memory and rotated log entries.
pub const DEFAULT_LOG_RETENTION_SECS: u64 = DEFAULT_LOG_RETENTION_DAYS * 24 * 60 * 60;
/// Active JSONL log file name written by `corantod`.
pub const DEFAULT_LOG_FILE_NAME: &str = "corantod.jsonl";
/// Tracing target reserved for frontend-originated events already stored in `LogHub`.
pub const FRONTEND_TRACING_TARGET: &str = "coranto::frontend";
/// Default entry count returned by `GET /api/v1/logs` when `limit` is omitted.
pub const DEFAULT_LOG_LIST_LIMIT: usize = 200;
/// Hard upper bound on `GET /api/v1/logs?limit=`.
pub const MAX_LOG_LIST_LIMIT: usize = 500;
/// Maximum bytes scanned from the tail of the persisted log file on startup.
const MAX_SEED_TAIL_BYTES: u64 = 1024 * 1024;

const REDACTED: &str = "[REDACTED]";

/// Substrings identifying sensitive structured log field keys whose values
/// must always be scrubbed before entering stderr, rolling files, memory, or exports.
const SENSITIVE_KEY_SUBSTRINGS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "authorization",
    "cookie",
    "csrf",
    "api_key",
    "apikey",
    "body_text",
    "raw_diff",
    "raw_email",
    "smtp",
    "private_key",
    "credential",
    "ssh_auth_sock",
    "gpg_agent_info",
    "session_id",
];

/// Returns current Unix timestamp in milliseconds.
pub fn unix_ms_now() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

/// Resolves the default Coranto log directory (`~/.coranto/logs`).
pub fn default_log_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        if !home.is_empty() {
            return PathBuf::from(home).join(".coranto").join("logs");
        }
    }
    PathBuf::from(".coranto").join("logs")
}

/// Resolves the effective log directory from explicit configuration and `db_path`.
///
/// Returns `None` when using an in-memory database without an explicit `log_dir`
/// so ephemeral unit tests never pollute `~/.coranto/logs`.
pub fn resolve_log_dir(explicit: Option<&Path>, db_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return Some(dir.to_path_buf());
    }
    if let Some(db) = db_path {
        if db.as_os_str() == ":memory:" {
            return None;
        }
        if let Some(state_dir) = derive_state_dir(db) {
            return Some(state_dir.join("logs"));
        }
    }
    Some(default_log_dir())
}

/// Returns `true` when a structured log field key should be unconditionally redacted.
pub fn is_sensitive_log_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace('-', "_");
    SENSITIVE_KEY_SUBSTRINGS
        .iter()
        .any(|needle| normalized.contains(needle))
}

/// Scrubs inline secrets, credentials, auth headers, and private keys from log text.
pub fn redact_log_text(input: &str) -> String {
    redact_string_secrets(input)
}

/// Redacts all values in a structured log fields map according to key sensitivity
/// and inline secret scanning.
pub fn redact_log_fields(fields: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, value) in fields {
        let scrubbed_value = if is_sensitive_log_key(key) {
            REDACTED.to_owned()
        } else {
            redact_log_text(value)
        };
        out.insert(key.clone(), scrubbed_value);
    }
    out
}

/// Returns a fully redacted clone of a [`LogEntryDto`].
pub fn redact_log_entry(entry: &LogEntryDto) -> LogEntryDto {
    let fields = entry
        .fields
        .as_ref()
        .map(redact_log_fields)
        .filter(|m| !m.is_empty());
    LogEntryDto {
        timestamp_unix_ms: entry.timestamp_unix_ms,
        level: entry.level,
        source: redact_log_text(&entry.source),
        component: redact_log_text(&entry.component),
        message: redact_log_text(&entry.message),
        fields,
    }
}

/// Configuration for [`LogHub`].
#[derive(Debug, Clone)]
pub struct LogHubConfig {
    pub log_dir: Option<PathBuf>,
    pub file_name: String,
    pub log_level: LogLevel,
    pub log_format: LogFormat,
    pub max_file_bytes: u64,
    pub max_rotated_files: usize,
    pub max_memory_entries: usize,
    /// Optional time-based retention window in seconds (`None` or `Some(0)` disables expiry).
    pub max_retention_secs: Option<u64>,
}

impl Default for LogHubConfig {
    fn default() -> Self {
        Self {
            log_dir: None,
            file_name: DEFAULT_LOG_FILE_NAME.to_owned(),
            log_level: LogLevel::Info,
            log_format: LogFormat::Text,
            max_file_bytes: DEFAULT_MAX_LOG_FILE_BYTES,
            max_rotated_files: DEFAULT_MAX_ROTATED_FILES,
            max_memory_entries: DEFAULT_MAX_MEMORY_ENTRIES,
            max_retention_secs: Some(DEFAULT_LOG_RETENTION_SECS),
        }
    }
}

struct FileSink {
    dir: PathBuf,
    file_name: String,
    active_path: PathBuf,
    file: Option<File>,
    current_size: u64,
    max_file_bytes: u64,
    max_rotated_files: usize,
    max_retention_secs: Option<u64>,
}

impl FileSink {
    fn open(config: &LogHubConfig, dir: PathBuf) -> Result<(Self, Vec<LogEntryDto>), DaemonError> {
        ensure_private_log_dir(&dir)?;
        let active_path = dir.join(&config.file_name);

        // Fail closed if the active log file or any rotated slot is a symlink or non-regular file.
        let existing_meta = reject_symlink_or_non_regular(&active_path)?;
        for idx in 1..=config.max_rotated_files {
            let rotated = dir.join(format!("{}.{idx}", config.file_name));
            reject_symlink_or_non_regular(&rotated)?;
        }

        prune_expired_rotated_files(
            &dir,
            &config.file_name,
            config.max_rotated_files,
            config.max_retention_secs,
            SystemTime::now(),
        )?;

        let cutoff_unix_ms = retention_cutoff_ms(unix_ms_now(), config.max_retention_secs);
        let seeded = if existing_meta.is_some() {
            seed_entries_from_tail(&active_path, config.max_memory_entries, cutoff_unix_ms)
        } else {
            Vec::new()
        };

        let (file, current_size) = open_private_log_file_append(&active_path)?;
        let sink = Self {
            dir,
            file_name: config.file_name.clone(),
            active_path,
            file: Some(file),
            current_size,
            max_file_bytes: config.max_file_bytes.max(128),
            max_rotated_files: config.max_rotated_files,
            max_retention_secs: config.max_retention_secs,
        };
        Ok((sink, seeded))
    }

    fn write_entry(&mut self, entry: &LogEntryDto) -> io::Result<()> {
        let mut line = serde_json::to_string(entry)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        line.push('\n');
        let bytes = line.as_bytes();

        if self.current_size > 0
            && self.current_size.saturating_add(bytes.len() as u64) > self.max_file_bytes
        {
            self.rotate()?;
        }

        if self.file.is_none() {
            let (file, size) = open_private_log_file_append(&self.active_path)
                .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err.to_string()))?;
            self.file = Some(file);
            self.current_size = size;
        }

        if let Some(file) = self.file.as_mut() {
            file.write_all(bytes)?;
            file.flush()?;
            self.current_size = self.current_size.saturating_add(bytes.len() as u64);
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close the current descriptor before renaming.
        self.file.take();

        rotate_log_files(&self.dir, &self.file_name, self.max_rotated_files)
            .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err.to_string()))?;
        prune_expired_rotated_files(
            &self.dir,
            &self.file_name,
            self.max_rotated_files,
            self.max_retention_secs,
            SystemTime::now(),
        )
        .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err.to_string()))?;

        let (file, size) = open_private_log_file_new(&self.active_path)
            .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err.to_string()))?;
        self.file = Some(file);
        self.current_size = size;
        Ok(())
    }
}

struct LogHubInner {
    log_dir: Option<PathBuf>,
    log_level: LogLevel,
    log_format: LogFormat,
    max_memory_entries: usize,
    max_retention_secs: Option<u64>,
    entries: Mutex<VecDeque<LogEntryDto>>,
    sink: Mutex<Option<FileSink>>,
}

/// Shared redacted logging hub backing `tracing`, rolling private JSONL files,
/// the bounded in-memory ring buffer, `GET /api/v1/logs`, and diagnostic export.
#[derive(Clone)]
pub struct LogHub {
    inner: Arc<LogHubInner>,
}

impl fmt::Debug for LogHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogHub")
            .field("log_dir", &self.inner.log_dir)
            .field("log_level", &self.inner.log_level)
            .field("log_format", &self.inner.log_format)
            .field("max_memory_entries", &self.inner.max_memory_entries)
            .finish()
    }
}

impl LogHub {
    /// Opens a `LogHub`, validating/creating the private `0700` log directory,
    /// rejecting symlinked directories or files, opening the `0600` JSONL log
    /// file, and pre-seeding the bounded ring buffer from the persisted tail.
    pub fn open(config: LogHubConfig) -> Result<Self, DaemonError> {
        let max_memory_entries = config.max_memory_entries.max(1);
        let (sink, seeded) = match config.log_dir.clone() {
            Some(dir) => {
                let (sink, entries) = FileSink::open(&config, dir)?;
                (Some(sink), entries)
            }
            None => (None, Vec::new()),
        };

        let mut ring = VecDeque::with_capacity(seeded.len().min(max_memory_entries));
        for entry in seeded {
            if ring.len() >= max_memory_entries {
                ring.pop_front();
            }
            ring.push_back(redact_log_entry(&entry));
        }

        Ok(Self {
            inner: Arc::new(LogHubInner {
                log_dir: config.log_dir,
                log_level: config.log_level,
                log_format: config.log_format,
                max_memory_entries,
                max_retention_secs: config.max_retention_secs,
                entries: Mutex::new(ring),
                sink: Mutex::new(sink),
            }),
        })
    }

    /// Creates an in-memory-only `LogHub` (no disk writes).
    pub fn in_memory(log_level: LogLevel, log_format: LogFormat) -> Self {
        Self {
            inner: Arc::new(LogHubInner {
                log_dir: None,
                log_level,
                log_format,
                max_memory_entries: DEFAULT_MAX_MEMORY_ENTRIES,
                max_retention_secs: Some(DEFAULT_LOG_RETENTION_SECS),
                entries: Mutex::new(VecDeque::new()),
                sink: Mutex::new(None),
            }),
        }
    }

    pub fn log_level(&self) -> LogLevel {
        self.inner.log_level
    }

    pub fn log_format(&self) -> LogFormat {
        self.inner.log_format
    }

    pub fn log_dir_display(&self) -> String {
        self.inner
            .log_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "memory".to_owned())
    }

    /// Redacts `entry`, appends it to the bounded ring buffer, and writes it to
    /// the rolling JSONL file (if configured). Returns the redacted entry.
    pub fn record(&self, entry: LogEntryDto) -> LogEntryDto {
        let redacted = redact_log_entry(&entry);

        {
            let mut ring = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            prune_ring_locked(&mut ring, unix_ms_now(), self.inner.max_retention_secs);
            if ring.len() >= self.inner.max_memory_entries {
                ring.pop_front();
            }
            ring.push_back(redacted.clone());
        }

        let mut sink_guard = self
            .inner
            .sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sink) = sink_guard.as_mut() {
            if let Err(err) = sink.write_entry(&redacted) {
                // Write directly to stderr without invoking `tracing` to avoid recursion.
                let _ = writeln!(io::stderr(), "corantod-log-sink-error: {err}");
            }
        }

        redacted
    }

    /// Removes in-memory entries older than the configured retention window at `now_ms`.
    pub fn prune_expired_at(&self, now_ms: u64) {
        let mut ring = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_ring_locked(&mut ring, now_ms, self.inner.max_retention_secs);
    }

    /// Queries retained redacted entries (newest-first) with optional filtering.
    pub fn query(
        &self,
        min_level: Option<LogLevel>,
        component_filter: Option<&str>,
        text_query: Option<&str>,
        limit: Option<usize>,
    ) -> LogListResponse {
        let effective_limit = limit
            .unwrap_or(DEFAULT_LOG_LIST_LIMIT)
            .clamp(1, MAX_LOG_LIST_LIMIT);
        let comp_needle = component_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let text_needle = text_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        let mut ring = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_ring_locked(&mut ring, unix_ms_now(), self.inner.max_retention_secs);
        let total_retained = ring.len();

        let entries: Vec<LogEntryDto> = ring
            .iter()
            .rev()
            .filter(|entry| {
                if let Some(min) = min_level {
                    if entry.level < min {
                        return false;
                    }
                }
                if let Some(ref comp) = comp_needle {
                    if !entry.component.to_ascii_lowercase().contains(comp) {
                        return false;
                    }
                }
                if let Some(ref q) = text_needle {
                    let in_msg = entry.message.to_ascii_lowercase().contains(q);
                    let in_comp = entry.component.to_ascii_lowercase().contains(q);
                    let in_src = entry.source.to_ascii_lowercase().contains(q);
                    let in_fields = entry.fields.as_ref().is_some_and(|map| {
                        map.iter().any(|(k, v)| {
                            k.to_ascii_lowercase().contains(q) || v.to_ascii_lowercase().contains(q)
                        })
                    });
                    if !(in_msg || in_comp || in_src || in_fields) {
                        return false;
                    }
                }
                true
            })
            .take(effective_limit)
            .map(redact_log_entry)
            .collect();

        LogListResponse {
            entries,
            log_dir: self.log_dir_display(),
            log_level: self.inner.log_level,
            log_format: self.inner.log_format,
            total_retained,
        }
    }

    /// Exports all retained redacted entries as a diagnostic bundle.
    pub fn export_bundle(&self, daemon_version: &str, api_version: &str) -> DiagnosticLogBundleDto {
        let mut ring = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_ring_locked(&mut ring, unix_ms_now(), self.inner.max_retention_secs);
        let entries: Vec<LogEntryDto> = ring.iter().rev().map(redact_log_entry).collect();

        DiagnosticLogBundleDto {
            exported_at: unix_ms_now(),
            daemon_version: daemon_version.to_owned(),
            api_version: api_version.to_owned(),
            log_level: self.inner.log_level,
            log_format: self.inner.log_format,
            redacted: true,
            entries,
        }
    }

    /// Formats a redacted entry according to the configured format (`text` or `json`)
    /// and writes it directly to stderr without calling back into `tracing`.
    pub fn write_stderr(&self, entry: &LogEntryDto) {
        let line = format_entry_line(entry, self.inner.log_format);
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
    }
}

/// Formats a single already-redacted [`LogEntryDto`] for stderr output.
pub fn format_entry_line(entry: &LogEntryDto, format: LogFormat) -> String {
    match format {
        LogFormat::Json => serde_json::to_string(entry).unwrap_or_else(|_| "{}".to_owned()),
        LogFormat::Text => {
            let level = entry.level.as_str().to_ascii_uppercase();
            let mut out = format!(
                "{} {:<5} [{}] {}: {}",
                entry.timestamp_unix_ms, level, entry.source, entry.component, entry.message
            );
            if let Some(ref fields) = entry.fields {
                for (k, v) in fields {
                    out.push(' ');
                    out.push_str(k);
                    out.push('=');
                    out.push_str(v);
                }
            }
            out
        }
    }
}

/// Custom `tracing_subscriber::Layer` that redacts every event, persists it to
/// [`LogHub`], and emits it to `stderr` in `text` or `json` format.
pub struct LogHubLayer {
    hub: LogHub,
}

impl LogHubLayer {
    pub fn new(hub: LogHub) -> Self {
        Self { hub }
    }
}

#[derive(Default)]
struct EventFieldVisitor {
    message: Option<String>,
    source: Option<String>,
    component: Option<String>,
    fields: BTreeMap<String, String>,
}

impl EventFieldVisitor {
    fn insert_field(&mut self, field: &Field, value: String) {
        match field.name() {
            "message" => {
                self.message = Some(value);
            }
            "source" => {
                self.source = Some(value);
            }
            "component" => {
                self.component = Some(value);
            }
            other => {
                self.fields.insert(other.to_owned(), value);
            }
        }
    }
}

impl Visit for EventFieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert_field(field, format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert_field(field, value.to_owned());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert_field(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert_field(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert_field(field, value.to_string());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert_field(field, value.to_string());
    }
}

fn map_tracing_level(level: &Level) -> LogLevel {
    match *level {
        Level::TRACE => LogLevel::Trace,
        Level::DEBUG => LogLevel::Debug,
        Level::INFO => LogLevel::Info,
        Level::WARN => LogLevel::Warn,
        Level::ERROR => LogLevel::Error,
    }
}

impl<S> Layer<S> for LogHubLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = EventFieldVisitor::default();
        event.record(&mut visitor);

        let target = event.metadata().target();
        let entry = LogEntryDto {
            timestamp_unix_ms: unix_ms_now(),
            level: map_tracing_level(event.metadata().level()),
            source: visitor.source.unwrap_or_else(|| "corantod".to_owned()),
            component: visitor.component.unwrap_or_else(|| target.to_owned()),
            message: visitor.message.unwrap_or_default(),
            fields: if visitor.fields.is_empty() {
                None
            } else {
                Some(visitor.fields)
            },
        };

        // Frontend events posted through `POST /api/v1/logs/frontend` are already
        // persisted directly into `LogHub` (guaranteeing capture even when a
        // global subscriber is not installed); avoid duplicating them in memory/disk.
        if target == FRONTEND_TRACING_TARGET {
            let redacted = redact_log_entry(&entry);
            self.hub.write_stderr(&redacted);
        } else {
            let redacted = self.hub.record(entry);
            self.hub.write_stderr(&redacted);
        }
    }
}

/// Initializes the global `tracing` subscriber backed by [`LogHub`].
///
/// Honors `RUST_LOG` when `explicit_log_level` is `None`. When
/// `explicit_log_level` is `Some(level)`, it sets the baseline filter to that
/// level explicitly.
pub fn init_daemon_tracing(
    config: LogHubConfig,
    explicit_log_level: Option<LogLevel>,
) -> Result<LogHub, DaemonError> {
    use tracing_subscriber::prelude::*;

    let filter = match explicit_log_level {
        Some(level) => EnvFilter::new(level.as_str()),
        None => EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new(config.log_level.as_str())),
    };
    let hub = LogHub::open(config)?;
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(LogHubLayer::new(hub.clone()))
        .try_init();
    Ok(hub)
}

/// Installs a minimal stderr-only fallback tracing subscriber used when
/// initializing the rolling log file directory itself fails.
pub fn init_fallback_stderr_tracing(log_level: LogLevel, log_format: LogFormat) {
    use tracing_subscriber::prelude::*;

    let hub = LogHub::in_memory(log_level, log_format);
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(log_level.as_str()));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(LogHubLayer::new(hub))
        .try_init();
}

/// Ensures `dir` exists as a real (non-symlink) directory with mode `0700` on Unix.
pub fn ensure_private_log_dir(dir: &Path) -> Result<(), DaemonError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to use symlink log directory `{}`",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(DaemonError::InvalidConfig(format!(
                    "log directory path `{}` is not a directory",
                    dir.display()
                )));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // Check existing parent isn't a symlinked `logs` ancestor trick where possible;
            // create directories then verify the leaf is strictly a real directory.
            fs::create_dir_all(dir)?;
            let meta = fs::symlink_metadata(dir)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to use symlink or non-directory log path `{}`",
                    dir.display()
                )));
            }
        }
        Err(err) => return Err(DaemonError::Io(err)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Rejects symlinks and non-regular files fail-closed.
pub fn reject_symlink_or_non_regular(path: &Path) -> Result<Option<fs::Metadata>, DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to follow symlink log file `{}`",
                    path.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to use non-regular log file `{}`",
                    path.display()
                )));
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(DaemonError::Io(err)),
    }
}

fn open_private_log_file_append(path: &Path) -> Result<(File, u64), DaemonError> {
    reject_symlink_or_non_regular(path)?;

    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file
    };

    #[cfg(not(unix))]
    let file = OpenOptions::new().create(true).append(true).open(path)?;

    let len = file.metadata()?.len();
    Ok((file, len))
}

fn open_private_log_file_new(path: &Path) -> Result<(File, u64), DaemonError> {
    reject_symlink_or_non_regular(path)?;

    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file
    };

    #[cfg(not(unix))]
    let file = OpenOptions::new().create_new(true).write(true).open(path)?;

    Ok((file, 0))
}

fn rotate_log_files(dir: &Path, base_name: &str, max_rotated: usize) -> Result<(), DaemonError> {
    let active = dir.join(base_name);
    reject_symlink_or_non_regular(&active)?;

    if max_rotated == 0 {
        match fs::remove_file(&active) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(DaemonError::Io(err)),
        }
        return Ok(());
    }

    let oldest = dir.join(format!("{base_name}.{max_rotated}"));
    if reject_symlink_or_non_regular(&oldest)?.is_some() {
        fs::remove_file(&oldest)?;
    }

    for idx in (1..max_rotated).rev() {
        let src = dir.join(format!("{base_name}.{idx}"));
        let dst = dir.join(format!("{base_name}.{}", idx + 1));
        if reject_symlink_or_non_regular(&src)?.is_some() {
            reject_symlink_or_non_regular(&dst)?;
            fs::rename(&src, &dst)?;
        }
    }

    let first_rotated = dir.join(format!("{base_name}.1"));
    reject_symlink_or_non_regular(&first_rotated)?;
    if reject_symlink_or_non_regular(&active)?.is_some() {
        fs::rename(&active, &first_rotated)?;
    }
    Ok(())
}

fn retention_cutoff_ms(now_ms: u64, max_retention_secs: Option<u64>) -> Option<u64> {
    let secs = max_retention_secs.filter(|&s| s > 0)?;
    Some(now_ms.saturating_sub(secs.saturating_mul(1000)))
}

fn prune_ring_locked(
    ring: &mut VecDeque<LogEntryDto>,
    now_ms: u64,
    max_retention_secs: Option<u64>,
) {
    let Some(cutoff_ms) = retention_cutoff_ms(now_ms, max_retention_secs) else {
        return;
    };
    ring.retain(|entry| entry.timestamp_unix_ms >= cutoff_ms);
}

fn prune_expired_rotated_files(
    dir: &Path,
    base_name: &str,
    max_rotated: usize,
    max_retention_secs: Option<u64>,
    now: SystemTime,
) -> Result<(), DaemonError> {
    let Some(secs) = max_retention_secs.filter(|&s| s > 0) else {
        return Ok(());
    };
    let max_age = Duration::from_secs(secs);
    for idx in 1..=max_rotated {
        let rotated = dir.join(format!("{base_name}.{idx}"));
        if let Some(meta) = reject_symlink_or_non_regular(&rotated)? {
            if let Ok(modified) = meta.modified() {
                if now.duration_since(modified).is_ok_and(|age| age >= max_age) {
                    match fs::remove_file(&rotated) {
                        Ok(()) => {}
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                        Err(err) => return Err(DaemonError::Io(err)),
                    }
                }
            }
        }
    }
    Ok(())
}

fn seed_entries_from_tail(
    path: &Path,
    max_entries: usize,
    cutoff_unix_ms: Option<u64>,
) -> Vec<LogEntryDto> {
    let Ok(mut file) = open_private_log_file_read(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let file_len = meta.len();
    let skip_first_line = file_len > MAX_SEED_TAIL_BYTES;
    if skip_first_line {
        let _ = file.seek(SeekFrom::Start(file_len - MAX_SEED_TAIL_BYTES));
    }

    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    if skip_first_line {
        // Discard potentially partial leading line when seeking into the middle of the file.
        let _ = lines.next();
    }

    let mut ring = VecDeque::with_capacity(max_entries.min(64));
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<LogEntryDto>(trimmed) {
            if let Some(cutoff) = cutoff_unix_ms {
                if entry.timestamp_unix_ms < cutoff {
                    continue;
                }
            }
            if ring.len() >= max_entries {
                ring.pop_front();
            }
            ring.push_back(redact_log_entry(&entry));
        }
    }
    ring.into_iter().collect()
}

fn open_private_log_file_read(path: &Path) -> Result<File, DaemonError> {
    reject_symlink_or_non_regular(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        Ok(OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?)
    }
    #[cfg(not(unix))]
    {
        Ok(OpenOptions::new().read(true).open(path)?)
    }
}
