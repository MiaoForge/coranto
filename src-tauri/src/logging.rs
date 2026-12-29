use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{EnvFilter, Layer};

const MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_ROTATED_FILES: usize = 5;
const LOG_FILE_NAME: &str = "coranto-desktop.jsonl";
const REDACTED: &str = "[REDACTED]";

const SENSITIVE_KEYS: &[&str] = &[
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
    "smtp",
    "private_key",
    "credential",
    "body_text",
    "raw_diff",
    "raw_email",
];

fn unix_ms_now() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

fn default_log_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".coranto").join("logs"))
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase().replace('-', "_");
    SENSITIVE_KEYS.iter().any(|s| lower.contains(s))
}

fn redact_text(input: &str) -> String {
    let mut out = input.to_owned();
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "sk-"] {
        out = redact_after_prefix(&out, prefix);
    }
    for scheme in ["bearer ", "basic ", "token "] {
        out = redact_after_ci(&out, scheme);
    }
    for hdr in [
        "authorization:",
        "proxy-authorization:",
        "x-coranto-csrf:",
        "x-api-key:",
        "x-auth-token:",
        "cookie:",
        "set-cookie:",
    ] {
        out = redact_after_ci(&out, hdr);
    }
    out
}

fn redact_after_prefix(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let boundary = pos == 0
            || rest[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        result.push_str(&rest[..pos + prefix.len()]);
        let after = &rest[pos + prefix.len()..];
        if boundary {
            let end = after
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | '"' | '\''))
                .unwrap_or(after.len());
            if end > 0 {
                result.push_str(REDACTED);
            }
            rest = &after[end..];
        } else {
            rest = after;
        }
    }
    result.push_str(rest);
    result
}

fn redact_after_ci(input: &str, marker: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let Some(pos) = lower.find(marker) else {
            break;
        };
        let end_marker = pos + marker.len();
        let after = &rest[end_marker..];
        let ws_len = after
            .bytes()
            .take_while(|b| matches!(*b, b' ' | b'\t'))
            .count();
        let val = &after[ws_len..];
        let val_end = val.find(['\r', '\n', '"', '\'']).unwrap_or(val.len());
        result.push_str(&rest[..end_marker + ws_len]);
        if val_end > 0 {
            result.push_str(REDACTED);
        }
        rest = &val[val_end..];
    }
    result.push_str(rest);
    result
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refusing symlink or non-directory log path",
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            let meta = fs::symlink_metadata(dir)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refusing symlink or non-directory log path",
                ));
            }
        }
        Err(err) => return Err(err),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn reject_symlink_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refusing symlink or non-regular log file",
                ));
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn open_private_log_file(path: &Path, create_new: bool) -> io::Result<(File, u64)> {
    reject_symlink_file(path)?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut opts = OpenOptions::new();
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        if create_new {
            opts.write(true).create_new(true);
        } else {
            opts.create(true).append(true);
        }
        let file = opts.open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file
    };
    #[cfg(not(unix))]
    let file = {
        let mut opts = OpenOptions::new();
        opts.write(true);
        if create_new {
            opts.create_new(true);
        } else {
            opts.create(true).append(true);
        }
        opts.open(path)?
    };
    let len = file.metadata()?.len();
    Ok((file, len))
}

struct RollingFileSink {
    dir: PathBuf,
    active_path: PathBuf,
    file: Option<File>,
    current_size: u64,
}

impl RollingFileSink {
    fn open(dir: PathBuf) -> io::Result<Self> {
        ensure_private_dir(&dir)?;
        let active_path = dir.join(LOG_FILE_NAME);
        reject_symlink_file(&active_path)?;
        for idx in 1..=MAX_ROTATED_FILES {
            reject_symlink_file(&dir.join(format!("{LOG_FILE_NAME}.{idx}")))?;
        }
        let (file, current_size) = open_private_log_file(&active_path, false)?;
        Ok(Self {
            dir,
            active_path,
            file: Some(file),
            current_size,
        })
    }

    fn write_json_line(&mut self, line: &str) -> io::Result<()> {
        let bytes_len = (line.len() + 1) as u64;
        if self.current_size > 0 && self.current_size.saturating_add(bytes_len) > MAX_LOG_FILE_BYTES
        {
            self.rotate()?;
        }
        if self.file.is_none() {
            let (file, size) = open_private_log_file(&self.active_path, false)?;
            self.file = Some(file);
            self.current_size = size;
        }
        if let Some(file) = self.file.as_mut() {
            writeln!(file, "{line}")?;
            file.flush()?;
            self.current_size = self.current_size.saturating_add(bytes_len);
        }
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.take();
        let oldest = self
            .dir
            .join(format!("{LOG_FILE_NAME}.{MAX_ROTATED_FILES}"));
        if reject_symlink_file(&oldest)? {
            fs::remove_file(&oldest)?;
        }
        for idx in (1..MAX_ROTATED_FILES).rev() {
            let src = self.dir.join(format!("{LOG_FILE_NAME}.{idx}"));
            let dst = self.dir.join(format!("{LOG_FILE_NAME}.{}", idx + 1));
            if reject_symlink_file(&src)? {
                reject_symlink_file(&dst)?;
                fs::rename(&src, &dst)?;
            }
        }
        let first = self.dir.join(format!("{LOG_FILE_NAME}.1"));
        reject_symlink_file(&first)?;
        if reject_symlink_file(&self.active_path)? {
            fs::rename(&self.active_path, &first)?;
        }
        let (file, size) = open_private_log_file(&self.active_path, true)?;
        self.file = Some(file);
        self.current_size = size;
        Ok(())
    }
}

struct DesktopLogLayer {
    sink: Arc<Mutex<Option<RollingFileSink>>>,
}

#[derive(Default)]
struct FieldVisitor {
    message: Option<String>,
    component: Option<String>,
    fields: BTreeMap<String, String>,
}

impl FieldVisitor {
    fn insert(&mut self, field: &Field, value: String) {
        match field.name() {
            "message" => self.message = Some(value),
            "component" => self.component = Some(value),
            other => {
                if is_sensitive_key(other) {
                    self.fields.insert(other.to_owned(), REDACTED.to_owned());
                } else {
                    self.fields.insert(other.to_owned(), redact_text(&value));
                }
            }
        }
    }
}

impl Visit for FieldVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.insert(field, format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, value.to_owned());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, value.to_string());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.insert(field, value.to_string());
    }
}

fn level_str(level: &Level) -> &'static str {
    match *level {
        Level::TRACE => "trace",
        Level::DEBUG => "debug",
        Level::INFO => "info",
        Level::WARN => "warn",
        Level::ERROR => "error",
    }
}

impl<S> Layer<S> for DesktopLogLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);

        let ts = unix_ms_now();
        let lvl = level_str(event.metadata().level());
        let component = redact_text(
            &visitor
                .component
                .unwrap_or_else(|| event.metadata().target().to_owned()),
        );
        let message = redact_text(&visitor.message.unwrap_or_default());

        let mut payload = serde_json::json!({
            "timestamp_unix_ms": ts,
            "level": lvl,
            "source": "coranto-desktop",
            "component": component,
            "message": message,
        });
        if !visitor.fields.is_empty() {
            payload["fields"] = serde_json::to_value(&visitor.fields).unwrap_or_default();
        }

        if let Ok(line) = serde_json::to_string(&payload) {
            let mut sink_guard = self
                .sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(sink) = sink_guard.as_mut() {
                let _ = sink.write_json_line(&line);
            }
        }

        let mut stderr = io::stderr().lock();
        let _ = writeln!(
            stderr,
            "{ts} {:<5} [coranto-desktop] {component}: {message}",
            lvl.to_ascii_uppercase()
        );
    }
}

/// Initializes structured tracing for `coranto-desktop` writing redacted events
/// to stderr and a private rolling file under `~/.coranto/logs/coranto-desktop.jsonl`.
pub fn init_desktop_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_dir = std::env::var_os("CORANTO_LOG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(default_log_dir);
    let sink = log_dir.and_then(|dir| RollingFileSink::open(dir).ok());

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(DesktopLogLayer {
            sink: Arc::new(Mutex::new(sink)),
        })
        .try_init();
}
