//! Gate 1 inspects a deliberately small command language. No command is run.
mod build;
mod files;
mod git;
mod shell;

use crate::{ensure_confined_path, path::is_worktree_git_entry, GuardrailViolation};
use std::path::{Path, PathBuf};

pub use git::{git_helper_subcommand, is_dangerous_git_config_key};

type Checked = Result<(), GuardrailViolation>;

fn forbidden(raw: &str, rule: &str, reason: &str) -> GuardrailViolation {
    GuardrailViolation::ForbiddenCommand {
        command: raw.into(),
        matched_rule: rule.into(),
        reason: reason.into(),
    }
}

fn validate_read_path(
    path: &str,
    root: &Path,
    cwd: &Path,
    _raw: &str,
) -> Result<PathBuf, GuardrailViolation> {
    ensure_confined_path(root, cwd, Path::new(path))
}

fn validate_write_path(
    path: &str,
    root: &Path,
    cwd: &Path,
    raw: &str,
) -> Result<PathBuf, GuardrailViolation> {
    let resolved = validate_read_path(path, root, cwd, raw)?;
    if is_worktree_git_entry(root, &resolved) || resolved == root {
        return Err(GuardrailViolation::PathEscape {
            requested: path.into(),
            resolved: resolved.display().to_string(),
            worktree: root.display().to_string(),
            reason: "protected worktree root or Git metadata".into(),
        });
    }
    Ok(resolved)
}

#[derive(Clone, Copy)]
struct Context<'a> {
    raw: &'a str,
    root: &'a Path,
    cwd: &'a Path,
    depth: u8,
}

impl Context<'_> {
    fn deny(self, rule: &str) -> GuardrailViolation {
        forbidden(self.raw, rule, "unsupported command or arguments")
    }
    fn read(self, path: &str) -> Result<PathBuf, GuardrailViolation> {
        validate_read_path(path, self.root, self.cwd, self.raw)
    }
    fn write(self, path: &str) -> Result<PathBuf, GuardrailViolation> {
        validate_write_path(path, self.root, self.cwd, self.raw)
    }
    fn nested(self) -> Result<Self, GuardrailViolation> {
        if self.depth >= 12 {
            return Err(self.deny("wrapper depth"));
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }
}

/// Validate both representations if the provider supplies both.
pub fn check_command(
    raw: &str,
    argv: Option<&[String]>,
    command_line: Option<&str>,
    root: &Path,
    cwd: &Path,
) -> Checked {
    let cwd = ensure_confined_path(root, root, cwd)?;
    let ctx = Context {
        raw,
        root,
        cwd: &cwd,
        depth: 0,
    };
    if !cwd.is_dir() || (argv.is_none() && command_line.is_none()) {
        return Err(ctx.deny("missing command or directory"));
    }
    if let Some(args) = argv {
        check_argv(ctx, args)?;
    }
    if let Some(line) = command_line {
        shell::inspect(ctx, line)?;
    }
    Ok(())
}

fn check_argv(ctx: Context<'_>, args: &[String]) -> Checked {
    if args.iter().any(|s| s.contains('\0')) {
        return Err(ctx.deny("NUL"));
    }
    let args = shell::assignments(ctx, args)?;
    let (exe, args) = args
        .split_first()
        .ok_or_else(|| ctx.deny("missing command"))?;
    let name = exe
        .strip_prefix("/usr/bin/")
        .or_else(|| exe.strip_prefix("/bin/"))
        .unwrap_or(exe);
    if name.contains('/') {
        return Err(ctx.deny("executable path"));
    }
    match name {
        "env" | "timeout" | "nice" | "nohup" | "command" | "sh" | "bash" | "dash" | "ash"
        | "ksh" | "mksh" | "zsh" | "csh" | "tcsh" | "fish" | "busybox" | "export" | "unset" => {
            shell::wrapper(ctx.nested()?, name, args)
        }
        name if name == "git" || git_helper_subcommand(name).is_some() => {
            git::inspect(ctx, name, args)
        }
        "gh" | "b4" => git::inspect(ctx, name, args),
        "python" | "python3" if matches!(args, [m, p, ..] if m == "-m" && p == "pytest") => {
            build::inspect("pytest", &args[2..], ctx.root, ctx.cwd, ctx.raw)
        }
        "cargo"
        | "make"
        | "gmake"
        | "cmake"
        | "ctest"
        | "meson"
        | "ninja"
        | "go"
        | "pytest"
        | "node"
        | "nodejs"
        | "npm"
        | "pnpm"
        | "yarn"
        | "rustfmt"
        | "clang-format"
        | "rustc"
        | "cc"
        | "gcc"
        | "g++"
        | "c++"
        | "clang"
        | "clang++"
        | "qemu-system-riscv64"
        | "qemu-system-riscv32"
        | "qemu-system-arm"
        | "qemu-system-aarch64"
        | "qemu-system-x86_64" => build::inspect(name, args, ctx.root, ctx.cwd, ctx.raw),
        _ => files::inspect(ctx, name, args),
    }
}
