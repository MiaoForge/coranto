use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

struct ParsedArgs {
    worktree: PathBuf,
    temp_dir: PathBuf,
    chdir: Option<PathBuf>,
    ro_worktree: bool,
    unshare_net: bool,
    minimal_ro_root: bool,
    ro_dirs: Vec<PathBuf>,
    wt_excludes: Vec<String>,
    program: OsString,
    args: Vec<OsString>,
}

fn parse_args() -> Result<ParsedArgs, String> {
    let mut worktree: Option<PathBuf> = None;
    let mut temp_dir: Option<PathBuf> = None;
    let mut chdir: Option<PathBuf> = None;
    let mut ro_worktree = false;
    let mut unshare_net = false;
    let mut minimal_ro_root = false;
    let mut ro_dirs: Vec<PathBuf> = Vec::new();
    let mut wt_excludes: Vec<String> = Vec::new();
    let mut saw_separator = false;
    let mut iter = std::env::args_os().skip(1);

    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--worktree") => {
                if worktree.is_some() {
                    return Err("duplicate --worktree option".to_owned());
                }
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --worktree".to_owned())?;
                worktree = Some(PathBuf::from(val));
            }
            Some("--temp-dir") => {
                if temp_dir.is_some() {
                    return Err("duplicate --temp-dir option".to_owned());
                }
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --temp-dir".to_owned())?;
                temp_dir = Some(PathBuf::from(val));
            }
            Some("--chdir") => {
                if chdir.is_some() {
                    return Err("duplicate --chdir option".to_owned());
                }
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --chdir".to_owned())?;
                chdir = Some(PathBuf::from(val));
            }
            Some("--ro-worktree") => {
                if ro_worktree {
                    return Err("duplicate --ro-worktree option".to_owned());
                }
                ro_worktree = true;
            }
            Some("--unshare-net") => {
                if unshare_net {
                    return Err("duplicate --unshare-net option".to_owned());
                }
                unshare_net = true;
            }
            Some("--minimal-ro-root") => {
                if minimal_ro_root {
                    return Err("duplicate --minimal-ro-root option".to_owned());
                }
                minimal_ro_root = true;
            }
            Some("--ro-dir") => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --ro-dir".to_owned())?;
                ro_dirs.push(PathBuf::from(val));
            }
            Some("--wt-exclude") => {
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value for --wt-exclude".to_owned())?;
                let name = val
                    .into_string()
                    .map_err(|_| "--wt-exclude must be valid UTF-8".to_owned())?;
                if name.is_empty()
                    || name == "."
                    || name == ".."
                    || name.contains('/')
                    || name.contains('\0')
                {
                    return Err(format!("invalid --wt-exclude name `{name}`"));
                }
                wt_excludes.push(name);
            }
            Some("--") => {
                saw_separator = true;
                break;
            }
            other => {
                return Err(format!(
                    "unexpected option `{}`",
                    other.unwrap_or("<non-utf8>")
                ));
            }
        }
    }

    if !saw_separator {
        return Err("missing `--` separator before target command".to_owned());
    }

    let program = iter
        .next()
        .ok_or_else(|| "missing target command after `--`".to_owned())?;
    let args: Vec<OsString> = iter.collect();

    Ok(ParsedArgs {
        worktree: worktree.ok_or_else(|| "missing required --worktree option".to_owned())?,
        temp_dir: temp_dir.ok_or_else(|| "missing required --temp-dir option".to_owned())?,
        chdir,
        ro_worktree,
        unshare_net,
        minimal_ro_root,
        ro_dirs,
        wt_excludes,
        program,
        args,
    })
}

fn validate_confined_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(format!("{label} must not contain NUL bytes"));
    }
    if !path.is_absolute() {
        return Err(format!("{label} `{}` must be absolute", path.display()));
    }

    let mut cur = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => cur.push(component),
            Component::Normal(part) => {
                cur.push(part);
                let meta = fs::symlink_metadata(&cur).map_err(|err| {
                    format!("{label} component `{}` inaccessible: {err}", cur.display())
                })?;
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "{label} component `{}` must not be a symlink",
                        cur.display()
                    ));
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "{label} `{}` must not contain `..` traversal components",
                    path.display()
                ));
            }
            Component::Prefix(_) => {
                return Err(format!(
                    "unsupported path prefix in {label} `{}`",
                    path.display()
                ));
            }
        }
    }

    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("{label} `{}` inaccessible: {err}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(format!(
            "{label} `{}` must be a real directory (not a symlink)",
            path.display()
        ));
    }

    let canon = fs::canonicalize(path)
        .map_err(|err| format!("failed to canonicalize {label} `{}`: {err}", path.display()))?;

    if canon == Path::new("/") || canon == Path::new("/tmp") || canon == Path::new("/var/tmp") {
        return Err(format!(
            "{label} `{}` must be an isolated subdirectory, not `/`, `/tmp`, or `/var/tmp`",
            canon.display()
        ));
    }

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if let Ok(canon_home) = fs::canonicalize(&home) {
            if canon == canon_home || canon_home.starts_with(&canon) {
                return Err(format!(
                    "{label} `{}` cannot be or contain HOME",
                    canon.display()
                ));
            }
        }
    }

    Ok(canon)
}

fn validate_chdir(
    chdir: Option<&Path>,
    canon_worktree: &Path,
    canon_temp_dir: &Path,
) -> Result<PathBuf, String> {
    let Some(requested) = chdir else {
        return Ok(canon_worktree.to_path_buf());
    };
    let canon = validate_confined_dir(requested, "--chdir")?;
    if !canon.starts_with(canon_worktree) && !canon.starts_with(canon_temp_dir) {
        return Err(format!(
            "--chdir `{}` must be inside --worktree `{}` or --temp-dir `{}`",
            canon.display(),
            canon_worktree.display(),
            canon_temp_dir.display()
        ));
    }
    Ok(canon)
}

#[cfg(unix)]
fn exec_confined(parsed: ParsedArgs) -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    let worktree = validate_confined_dir(&parsed.worktree, "--worktree")?;
    let temp_dir = validate_confined_dir(&parsed.temp_dir, "--temp-dir")?;
    let target_cwd = validate_chdir(parsed.chdir.as_deref(), &worktree, &temp_dir)?;

    let mut validated_ro_dirs = Vec::with_capacity(parsed.ro_dirs.len());
    for dir in &parsed.ro_dirs {
        validated_ro_dirs.push(validate_confined_dir(dir, "--ro-dir")?);
    }

    // Fail closed: apply Landlock BEFORE chdir/exec; never execute if confinement fails.
    coranto_sandbox::landlock::apply_landlock_policy_full(
        &worktree,
        &temp_dir,
        parsed.ro_worktree,
        parsed.unshare_net,
        parsed.minimal_ro_root,
        &validated_ro_dirs,
        &parsed.wt_excludes,
    )
    .map_err(|err| err.to_string())?;

    std::env::set_current_dir(&target_cwd)
        .map_err(|err| format!("failed to chdir to `{}`: {err}", target_cwd.display()))?;

    let err = std::process::Command::new(&parsed.program)
        .args(&parsed.args)
        .exec();
    Err(format!(
        "failed to exec `{}`: {err}",
        parsed.program.to_string_lossy()
    ))
}

#[cfg(not(unix))]
fn exec_confined(_parsed: ParsedArgs) -> Result<(), String> {
    Err("coranto-landlock-exec is only supported on Linux".to_owned())
}

fn init_stderr_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("error"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .try_init();
}

fn main() -> ExitCode {
    init_stderr_tracing();

    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(first) = raw_args.first() {
        if first == "--probe" {
            let unshare_net = match raw_args.get(1..) {
                Some([]) => false,
                Some([opt]) if opt == "--unshare-net" => true,
                _ => {
                    tracing::error!("coranto-landlock-exec: unexpected arguments for --probe");
                    return ExitCode::from(126);
                }
            };
            return match coranto_sandbox::landlock::probe_mount_ns_in_helper_with_options(
                unshare_net,
            ) {
                Ok(_) => ExitCode::SUCCESS,
                Err(err) => {
                    tracing::error!("coranto-landlock-exec: {err}");
                    ExitCode::from(126)
                }
            };
        }
    }

    let parsed = match parse_args() {
        Ok(parsed) => parsed,
        Err(msg) => {
            tracing::error!("coranto-landlock-exec: {msg}");
            return ExitCode::from(126);
        }
    };

    if let Err(msg) = exec_confined(parsed) {
        tracing::error!("coranto-landlock-exec: {msg}");
        return ExitCode::from(126);
    }

    ExitCode::SUCCESS
}
