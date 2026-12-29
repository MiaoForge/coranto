use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::session::generate_random_hex_token;

const DEFAULT_SECRET_FILENAME: &str = "bootstrap-secret";

fn is_absolute_env_dir(raw: &OsStr) -> bool {
    let path = Path::new(raw);
    if path.is_absolute() {
        return true;
    }
    let text = raw.to_string_lossy();
    let bytes = text.as_bytes();
    // Recognize Windows drive-rooted paths (`C:\...`, `C:/...`) and UNC paths
    // even when unit-tested on Unix hosts.
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || text.starts_with(r"\\")
}

/// Pure resolver for the default bootstrap secret file path across Unix and
/// Windows environment variables (`XDG_RUNTIME_DIR` -> `HOME` -> `LOCALAPPDATA`
/// -> `USERPROFILE`).
pub fn resolve_bootstrap_secret_path_from(
    xdg_runtime_dir: Option<&OsStr>,
    home_dir: Option<&OsStr>,
    local_appdata: Option<&OsStr>,
    userprofile: Option<&OsStr>,
) -> Result<PathBuf, DaemonError> {
    if let Some(runtime_dir) = xdg_runtime_dir.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(runtime_dir) {
            return Ok(PathBuf::from(runtime_dir)
                .join("coranto")
                .join(DEFAULT_SECRET_FILENAME));
        }
    }
    if let Some(home) = home_dir.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(home) {
            return Ok(PathBuf::from(home)
                .join(".coranto")
                .join("run")
                .join(DEFAULT_SECRET_FILENAME));
        }
    }
    if let Some(local) = local_appdata.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(local) {
            return Ok(PathBuf::from(local)
                .join("Coranto")
                .join("run")
                .join(DEFAULT_SECRET_FILENAME));
        }
    }
    if let Some(profile) = userprofile.filter(|s| !s.is_empty()) {
        if is_absolute_env_dir(profile) {
            return Ok(PathBuf::from(profile)
                .join(".coranto")
                .join("run")
                .join(DEFAULT_SECRET_FILENAME));
        }
    }
    Err(DaemonError::InvalidConfig(
        "cannot determine private runtime directory; set --bootstrap-secret-file or --bootstrap-secret"
            .to_owned(),
    ))
}

/// Resolves the default private path used to store an auto-generated bootstrap
/// secret: `$XDG_RUNTIME_DIR/coranto/bootstrap-secret`,
/// `~/.coranto/run/bootstrap-secret`, `%LOCALAPPDATA%\Coranto\run\bootstrap-secret`,
/// or `%USERPROFILE%\.coranto\run\bootstrap-secret`.
pub fn default_bootstrap_secret_path() -> Result<PathBuf, DaemonError> {
    resolve_bootstrap_secret_path_from(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
        std::env::var_os("USERPROFILE").as_deref(),
    )
}

/// Removes a runtime file (such as an auto-generated bootstrap secret or ready
/// file) during shutdown, ignoring `NotFound`.
pub fn remove_private_file(path: &Path) -> Result<(), DaemonError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(DaemonError::Io(err)),
    }
}

/// Ensures `dir` exists as a real (non-symlink) directory with mode `0700` on Unix.
pub fn ensure_private_dir(dir: &Path) -> Result<(), DaemonError> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() {
            return Err(DaemonError::InvalidConfig(format!(
                "refusing to use symlink runtime directory `{}`",
                dir.display()
            )));
        }
        if !meta.is_dir() {
            return Err(DaemonError::InvalidConfig(format!(
                "runtime directory path `{}` is not a directory",
                dir.display()
            )));
        }
    } else {
        fs::create_dir_all(dir)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Atomically writes `secret` to `path` with mode `0600` (on Unix).
///
/// Safety invariants:
/// - Refuses symlink targets (and non-regular files such as directories/FIFOs).
/// - Creates a unique temporary file in the same directory using `O_CREAT | O_EXCL | O_NOFOLLOW`
///   and mode `0600`, writes and `sync_all`s it, enforces exact `0600` permissions, and
///   atomically `rename`s it over `path` so existing looser permissions (e.g. `0644`) are
///   always replaced with `0600`.
pub fn write_secret_file(path: &Path, secret: &str) -> Result<(), DaemonError> {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err(DaemonError::InvalidConfig(format!(
            "invalid bootstrap secret file path `{}`",
            path.display()
        )));
    };
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    if let Ok(meta) = fs::symlink_metadata(parent) {
        if meta.file_type().is_symlink() {
            return Err(DaemonError::InvalidConfig(format!(
                "refusing to write bootstrap secret inside symlink directory `{}`",
                parent.display()
            )));
        }
    } else {
        ensure_private_dir(parent)?;
    }

    reject_unsafe_target(path)?;

    let suffix = generate_random_hex_token()?;
    let tmp_name = format!(".{file_name}.tmp.{}.{}", std::process::id(), &suffix[..16]);
    let tmp_path = parent.join(tmp_name);

    let write_res = write_temp_file(&tmp_path, secret.as_bytes());
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    // Re-check target immediately before rename to reject symlink races.
    if let Err(err) = reject_unsafe_target(path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DaemonError::Io(err));
    }

    #[cfg(unix)]
    if let Ok(dir_file) = fs::File::open(parent) {
        let _ = dir_file.sync_all();
    }

    Ok(())
}

fn reject_unsafe_target(path: &Path) -> Result<(), DaemonError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to overwrite symlink bootstrap secret target `{}`",
                    path.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(DaemonError::InvalidConfig(format!(
                    "refusing to overwrite non-regular file `{}`",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(DaemonError::Io(err)),
    }
}

fn write_temp_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    use std::io::Write;

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    Ok(())
}
