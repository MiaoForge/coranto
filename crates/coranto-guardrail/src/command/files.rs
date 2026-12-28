use super::*;
fn inspect_printf(args: &[String], raw: &str) -> Result<(), GuardrailViolation> {
    let format = match args {
        [end, format, ..] if end == "--" => format,
        [format, ..] if !format.starts_with('-') => format,
        _ => {
            return Err(forbidden(
                raw,
                "printf",
                "expected an output format without options",
            ))
        }
    };
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch == '%'
            && !matches!(
                chars.next(),
                Some('%' | 's' | 'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'f' | 'c' | 'q' | 'b')
            )
        {
            return Err(forbidden(raw, "printf", "unsupported output conversion"));
        }
    }
    Ok(())
}

// Each option is either a switch or consumes one typed operand. Unknown
// options (including long prefixes) never inherit another tool's grammar.
pub(super) fn inspect(ctx: Context<'_>, tool: &str, args: &[String]) -> Checked {
    let deny = || ctx.deny(tool);
    let (short, long) = match tool {
        "printf" => return inspect_printf(args, ctx.raw),
        "echo" | "true" | "false" | "pwd" => return Ok(()),
        "cat" => ("AbEnsTtv", "--number --show-all"),
        "head" | "tail" => ("qv", "--quiet"),
        "ls" => ("laAhtSr1Fd", "--all --almost-all --long --color=auto"),
        "stat" => ("", "--terse"),
        "wc" => ("clmwL", "--lines --words --bytes --chars"),
        "grep" | "egrep" | "fgrep" => (
            "inrvwFxElchHqs",
            "--line-number --recursive --fixed-strings --ignore-case --color --color=auto",
        ),
        "rg" => (
            "inwvFxlchHqsS",
            "--line-number --fixed-strings --ignore-case --hidden --files --no-heading",
        ),
        "fd" => ("HiIs", "--hidden --ignore-case"),
        "diff" => (
            "iuwbq",
            "--unified --brief --ignore-all-space --no-dereference",
        ),
        "find" => return find(ctx, args),
        "mkdir" => ("p", "--parents"),
        "touch" => ("acm", ""),
        "cp" | "mv" => ("fin", ""),
        "rm" => ("firR", "--recursive --force"),
        "rmdir" | "chmod" => ("", ""),
        _ => return Err(deny()),
    };
    let mut it = args.iter().map(String::as_str);
    let mut operands = Vec::new();
    let mut pattern = matches!(tool, "grep" | "fgrep" | "egrep" | "rg" | "fd");
    while let Some(arg) = it.next() {
        if arg == "--" {
            operands.extend(it);
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            operands.push(arg);
            continue;
        }
        if arg.starts_with("--") {
            if tool == "rg" && arg == "--files" {
                pattern = false;
            }
            if long.split_ascii_whitespace().any(|s| arg == s) {
                continue;
            }
            let (name, value) = arg
                .split_once('=')
                .map_or((arg, None), |(n, v)| (n, Some(v)));
            match (tool, name) {
                ("grep" | "egrep" | "fgrep" | "rg", "--file" | "--regexp") => {
                    let val = value.or_else(|| it.next()).ok_or_else(deny)?;
                    if name == "--file" {
                        ctx.read(val)?;
                    }
                    pattern = false;
                }
                ("rg", "--ignore-file") => {
                    ctx.read(value.or_else(|| it.next()).ok_or_else(deny)?)?;
                }
                _ => return Err(deny()),
            }
            continue;
        }
        if matches!(tool, "head" | "tail") && arg[1..].parse::<u32>().is_ok() {
            continue;
        }
        for (i, ch) in arg[1..].char_indices() {
            let numeric = matches!((tool, ch), ("head" | "tail", 'n' | 'c') | ("diff", 'U'));
            let search = matches!((tool, ch), ("grep" | "fgrep" | "egrep" | "rg", 'e' | 'f'));
            if numeric || search || matches!((tool, ch), ("diff", 'X') | ("fd", 't' | 'e')) {
                let inline = &arg[i + 2..];
                let val = if inline.is_empty() {
                    it.next().ok_or_else(deny)?
                } else {
                    inline
                };
                if numeric {
                    val.parse::<u32>().map_err(|_| deny())?;
                }
                if matches!(ch, 'f' | 'X') {
                    ctx.read(val)?;
                }
                if search {
                    pattern = false;
                }
                break;
            }
            if !short.contains(ch) {
                return Err(deny());
            }
        }
    }
    if pattern && !operands.is_empty() {
        operands.remove(0);
    }
    if tool == "chmod" {
        let Some((mode, paths)) = operands.split_first() else {
            return Err(deny());
        };
        if !matches!(*mode, "+x" | "u+x" | "644" | "755" | "600" | "700") {
            return Err(deny());
        }
        operands = paths.to_vec();
    }
    if matches!(tool, "cp" | "mv") {
        let [src, dest] = operands.as_slice() else {
            return Err(deny());
        };
        let source = ctx.write(src)?;
        if source.is_dir() || ctx.cwd.join(src).is_symlink() {
            return Err(deny());
        }
        let target = ctx.read(dest)?;
        if target.is_dir() {
            let leaf = Path::new(src).file_name().ok_or_else(deny)?;
            Context {
                cwd: &target,
                ..ctx
            }
            .write(leaf.to_str().ok_or_else(deny)?)?;
        } else {
            ctx.write(dest)?;
        }
        return Ok(());
    }
    for path in operands {
        if matches!(tool, "mkdir" | "touch" | "rm" | "rmdir" | "chmod") {
            ctx.write(path)?;
        } else {
            ctx.read(path)?;
        }
    }
    Ok(())
}

fn find(ctx: Context<'_>, args: &[String]) -> Checked {
    let mut it = args.iter().map(String::as_str).peekable();
    while let Some(path) = it.next_if(|s| !s.starts_with('-')) {
        ctx.read(path)?;
    }
    while let Some(arg) = it.next() {
        match arg {
            "-print" | "-print0" | "-a" | "-o" | "-empty" => {}
            "-type" | "-name" | "-iname" | "-path" | "-maxdepth" | "-mindepth" => {
                it.next().ok_or_else(|| ctx.deny("find"))?;
            }
            _ => return Err(ctx.deny("find")),
        }
    }
    Ok(())
}
