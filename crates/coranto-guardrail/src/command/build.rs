//! Supported local build invocations. Project recipes still require the launch sandbox.
//! No arbitrary command tails, response files or implicit forwarding to another tool.
use std::path::Path;

use super::{forbidden, validate_write_path, GuardrailViolation};

fn word(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-.".contains(&b))
}

fn number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn inspect(
    tool: &str,
    args: &[String],
    root: &Path,
    cwd: &Path,
    raw: &str,
) -> Result<(), GuardrailViolation> {
    let reject = || forbidden(raw, tool, "unsupported build mode, option or operand");
    let path = |s: &str| {
        if s.is_empty()
            || s.starts_with(['-', '@'])
            || s == "/dev/null"
            || s.contains(['=', ':', ';'])
        {
            return Err(reject());
        }
        validate_write_path(s, root, cwd, raw).map(|_| ())
    };
    // A project directory can be the worktree root. An output file cannot.
    let directory = |s: &str| if s == "." { Ok(()) } else { path(s) };
    let argv: Vec<_> = args.iter().map(String::as_str).collect();
    let mut args = argv.iter().copied().peekable();
    match tool {
        "make" | "gmake" => return inspect_make_operands(tool, &argv, root, cwd, raw),
        "qemu-system-riscv64"
        | "qemu-system-riscv32"
        | "qemu-system-x86_64"
        | "qemu-system-aarch64"
        | "qemu-system-arm" => return inspect_qemu_operands(tool, &argv, root, cwd, raw),
        "cargo" => {
            let mode = args.next().ok_or_else(reject)?;
            if !matches!(
                mode,
                "build"
                    | "check"
                    | "test"
                    | "clippy"
                    | "fmt"
                    | "doc"
                    | "bench"
                    | "metadata"
                    | "tree"
                    | "--version"
                    | "--help"
                    | "-V"
                    | "-h"
            ) {
                return Err(reject());
            }
            while let Some(arg) = args.next() {
                match arg {
                    "--" => {
                        return match (mode, args.collect::<Vec<_>>().as_slice()) {
                            ("test", ["--nocapture"])
                            | ("clippy", ["-D", "warnings"])
                            | ("fmt", ["--check"]) => Ok(()),
                            _ => Err(reject()),
                        }
                    }
                    "--workspace"
                    | "--all"
                    | "--all-targets"
                    | "--lib"
                    | "--bins"
                    | "--tests"
                    | "--examples"
                    | "--benches"
                    | "--doc"
                    | "--release"
                    | "--all-features"
                    | "--no-default-features"
                    | "--locked"
                    | "--offline"
                    | "--frozen"
                    | "--no-run"
                    | "--no-fail-fast"
                    | "--check"
                    | "-q"
                    | "--quiet"
                    | "-v"
                    | "--verbose" => {}
                    "-p" | "--package" | "--exclude" | "--bin" | "--test" | "--example"
                    | "--profile" | "--features" | "--target" | "--color" | "--message-format"
                        if args.next().is_some_and(word) => {}
                    "-j" | "--jobs" if args.next().is_some_and(number) => {}
                    _ if mode == "test" && word(arg) => {}
                    _ => return Err(reject()),
                }
            }
        }
        "cmake" => {
            if args.next_if_eq(&"--build").is_some() {
                directory(args.next().ok_or_else(reject)?)?;
                while let Some(arg) = args.next() {
                    match arg {
                        "--target" | "--config" if args.next().is_some_and(word) => {}
                        "--parallel" | "-j" => {
                            args.next_if(|n| number(n));
                        }
                        "--verbose" => {}
                        _ if arg.strip_prefix("-j").is_some_and(number) => {}
                        _ => return Err(reject()),
                    }
                }
            } else {
                let mut configure = false;
                while let Some(arg) = args.next() {
                    match arg {
                        "-S" | "-B" => {
                            directory(args.next().ok_or_else(reject)?)?;
                            configure = true;
                        }
                        "-G" if matches!(args.next(), Some("Ninja" | "Unix Makefiles")) => {}
                        "-DCMAKE_BUILD_TYPE=Debug"
                        | "-DCMAKE_BUILD_TYPE=Release"
                        | "-DCMAKE_BUILD_TYPE=RelWithDebInfo"
                        | "-DCMAKE_BUILD_TYPE=MinSizeRel"
                        | "-DBUILD_TESTING=ON"
                        | "-DBUILD_TESTING=OFF" => {}
                        _ => return Err(reject()),
                    }
                }
                if !configure {
                    return Err(reject());
                }
            }
        }
        "ctest" => {
            while let Some(arg) = args.next() {
                match arg {
                    "--test-dir" => directory(args.next().ok_or_else(reject)?)?,
                    "-R" | "-E" if args.next().is_some_and(word) => {}
                    "-j" if args.next().is_some_and(number) => {}
                    "-V" | "--output-on-failure" => {}
                    _ if arg.strip_prefix("-j").is_some_and(number) => {}
                    _ => return Err(reject()),
                }
            }
        }
        "ninja" => {
            // A single leading directory keeps all remaining targets relative to it.
            if args.next_if_eq(&"-C").is_some() {
                directory(args.next().ok_or_else(reject)?)?;
            }
            while let Some(arg) = args.next() {
                match arg {
                    "-j" | "-k" if args.next().is_some_and(number) => {}
                    "-v" | "-n" => {}
                    _ if arg.strip_prefix("-j").is_some_and(number) => {}
                    _ if word(arg) && !matches!(arg, "." | "..") => {}
                    _ => return Err(reject()),
                }
            }
        }
        "meson" => match argv.as_slice() {
            ["setup", dir] | ["compile" | "test", "-C", dir] => directory(dir)?,
            ["setup", dir, source] => {
                directory(dir)?;
                directory(source)?;
            }
            ["compile" | "test"] => {}
            _ => return Err(reject()),
        },
        "go" => {
            if !matches!(args.next(), Some("build" | "test" | "vet")) {
                return Err(reject());
            }
            for arg in args {
                match arg {
                    "-v" | "-race" | "-count=1" => {}
                    "." | "./..." => {}
                    _ if arg.starts_with("./") || arg.ends_with(".go") => path(arg)?,
                    _ => return Err(reject()),
                }
            }
        }
        "npm" | "pnpm" | "yarn" => match argv.as_slice() {
            ["run", "build" | "lint" | "typecheck" | "test" | "check"] | ["test"] => {}
            ["build" | "lint" | "typecheck" | "check"] if tool != "npm" => {}
            _ => return Err(reject()),
        },
        "node" | "nodejs" => match argv.as_slice() {
            ["--check", file] => path(file)?,
            ["--version"] => {}
            _ => return Err(reject()),
        },
        "pytest" => {
            for arg in args {
                if !matches!(arg, "-q" | "-v" | "-x" | "--quiet" | "--verbose") {
                    directory(arg)?;
                }
            }
        }
        "gcc" | "cc" | "clang" | "clang++" | "g++" | "c++" | "rustc" => {
            let rust = tool == "rustc";
            let mut source = false;
            while let Some(arg) = args.next() {
                match arg {
                    "-o" => path(args.next().ok_or_else(reject)?)?,
                    "-I" if !rust => path(args.next().ok_or_else(reject)?)?,
                    "-c" | "-Wall" | "-Wextra" | "-Werror" | "-O0" | "-O2" | "-fsyntax-only"
                        if !rust => {}
                    "--edition=2018" | "--edition=2021" | "--edition=2024" | "--emit=metadata"
                        if rust => {}
                    "-g" | "-O" => {}
                    _ => {
                        path(arg)?;
                        let ext = Path::new(arg).extension().and_then(|e| e.to_str());
                        if !matches!(
                            (rust, ext),
                            (true, Some("rs")) | (false, Some("c" | "cc" | "cpp" | "cxx"))
                        ) {
                            return Err(reject());
                        }
                        source = true;
                    }
                }
            }
            if !source {
                return Err(reject());
            }
        }
        "rustfmt" | "clang-format" => {
            if !matches!(
                (tool, args.next()),
                ("rustfmt", Some("--check")) | ("clang-format", Some("--dry-run"))
            ) {
                return Err(reject());
            }
            if args.peek().is_none() {
                return Err(reject());
            }
            for file in args {
                path(file)?;
            }
        }
        _ => return Err(reject()),
    }
    Ok(())
}
fn inspect_make_operands(
    cmd_name: &str,
    args: &[&str],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    // Only plain targets and scheduling/display options. Assignments
    // and makefile selection change the program being evaluated.
    for arg in args {
        let jobs = arg
            .strip_prefix("-j")
            .or_else(|| arg.strip_prefix("--jobs="));
        if matches!(
            *arg,
            "-j" | "-k"
                | "-s"
                | "-n"
                | "--jobs"
                | "--keep-going"
                | "--silent"
                | "--dry-run"
                | "--no-print-directory"
                | "--print-directory"
                | "--version"
                | "--help"
                | "--output-sync"
        ) || jobs.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        if arg.starts_with('-')
            || arg.is_empty()
            || !arg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/+".contains(&b))
        {
            return Err(forbidden(
                raw_display,
                cmd_name,
                "expected a plain make target or supported option",
            ));
        }
        validate_write_path(arg, canonical_worktree, resolved_cwd, raw_display)?;
    }
    Ok(())
}

fn inspect_qemu_operands(
    cmd_name: &str,
    args: &[&str],
    canonical_worktree: &Path,
    resolved_cwd: &Path,
    raw_display: &str,
) -> Result<(), GuardrailViolation> {
    let mut options = args.iter();
    while let Some(arg) = options.next() {
        match *arg {
            "-nographic" | "-no-reboot" | "-no-shutdown" | "-version" => {}
            "-kernel" | "-initrd" | "-dtb" => {
                let path = options
                    .next()
                    .filter(|p| !p.is_empty() && !p.starts_with('-') && !p.contains([':', ',']))
                    .ok_or_else(|| {
                        forbidden(raw_display, cmd_name, "expected a local image path")
                    })?;
                validate_write_path(path, canonical_worktree, resolved_cwd, raw_display)?;
            }
            _ => {
                return Err(forbidden(
                    raw_display,
                    cmd_name,
                    "unsupported QEMU argument",
                ))
            }
        }
    }
    Ok(())
}
