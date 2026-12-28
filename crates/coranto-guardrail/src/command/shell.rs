use super::*;
fn check_environment(key: &str, value: Option<&str>, raw: &str) -> Result<(), GuardrailViolation> {
    let allowed = match key {
        "RUST_LOG" => matches!(
            value,
            None | Some("off" | "error" | "warn" | "info" | "debug" | "trace")
        ),
        "RUST_BACKTRACE" => matches!(value, None | Some("0" | "1" | "full")),
        "CARGO_TERM_COLOR" => matches!(value, None | Some("auto" | "always" | "never")),
        "NO_COLOR" | "CLICOLOR" | "CLICOLOR_FORCE" | "FORCE_COLOR" => {
            matches!(value, None | Some("" | "0" | "1"))
        }
        "LANG" | "LC_ALL" | "LC_CTYPE" | "LC_COLLATE" | "LC_MESSAGES" | "LC_NUMERIC"
        | "LC_TIME" => matches!(
            value,
            None | Some("C" | "POSIX" | "C.UTF-8" | "en_US.UTF-8")
        ),
        _ => false,
    };
    if !allowed {
        return Err(forbidden(
            raw,
            "environment",
            "unsupported environment variable or value",
        ));
    }
    Ok(())
}

pub(super) fn assignments<'a>(
    ctx: Context<'_>,
    mut args: &'a [String],
) -> Result<&'a [String], GuardrailViolation> {
    while let Some((key, val)) = args.first().and_then(|s| s.split_once('=')) {
        check_environment(key, Some(val), ctx.raw)?;
        args = &args[1..];
    }
    Ok(args)
}

pub(super) fn directory(ctx: Context<'_>, target: &str) -> Result<PathBuf, GuardrailViolation> {
    let resolved = ctx.read(target)?;
    let mut walk = ctx.cwd.to_path_buf();
    for part in Path::new(target).components() {
        walk.push(part);
        if !walk.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(ctx.deny("expected real directory components"));
        }
    }
    Ok(resolved)
}

pub(super) fn wrapper(ctx: Context<'_>, name: &str, args: &[String]) -> Checked {
    let deny = || ctx.deny(name);
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let mut rest = words.as_slice();
    let mut cwd = None;
    match name {
        "export" | "unset" => {
            if rest.is_empty() {
                return Err(deny());
            }
            for arg in rest {
                if name == "unset" {
                    check_environment(arg, None, ctx.raw)?;
                } else {
                    let (key, val) = arg.split_once('=').ok_or_else(deny)?;
                    check_environment(key, Some(val), ctx.raw)?;
                }
            }
            return Ok(());
        }
        "env" => {
            while let [opt, tail @ ..] = rest {
                if !opt.starts_with('-') {
                    break;
                }
                rest = tail;
                if *opt == "--" {
                    break;
                }
                let (flag, value) = match *opt {
                    "-C" | "-u" | "--unset" | "--chdir" => {
                        let (val, tail) = rest.split_first().ok_or_else(deny)?;
                        rest = tail;
                        (*opt, *val)
                    }
                    s if s.starts_with("--") => s.split_once('=').ok_or_else(deny)?,
                    s if s.starts_with("-C") || s.starts_with("-u") => s.split_at(2),
                    _ => return Err(deny()),
                };
                match flag {
                    "-C" | "--chdir" if cwd.is_none() => cwd = Some(directory(ctx, value)?),
                    "-u" | "--unset" => check_environment(value, None, ctx.raw)?,
                    _ => return Err(deny()),
                }
            }
        }
        "command" if matches!(rest, ["-v" | "-V", _]) => return Ok(()),
        "command" | "nohup" => {
            if let ["--", tail @ ..] = rest {
                rest = tail;
            }
        }
        "nice" => {
            if let ["-n", n, tail @ ..] = rest {
                n.parse::<i8>().map_err(|_| deny())?;
                rest = tail;
            }
        }
        "timeout" => {
            let (n, tail) = rest.split_first().ok_or_else(deny)?;
            n.strip_suffix('s')
                .unwrap_or(n)
                .parse::<u32>()
                .map_err(|_| deny())?;
            rest = tail;
        }
        "busybox" if matches!(rest, ["sh" | "ash", ..]) => {}
        "busybox" => return Err(deny()),
        _ => {
            let [options @ .., flag, script] = rest else {
                return Err(deny());
            };
            if script.trim().is_empty()
                || script.starts_with(['-', '+'])
                || !matches!(*flag, "-c" | "-ec" | "-uc" | "-euc" | "-uec")
                || !matches!(options, [] | ["-e" | "-u" | "-eu"] | ["-o", "pipefail"])
            {
                return Err(deny());
            }
            if matches!(name, "csh" | "tcsh" | "fish" | "zsh")
                && (*flag != "-c"
                    || !options.is_empty()
                    || !script
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b" _-./".contains(&b)))
            {
                return Err(deny());
            }
            return inspect(ctx, script);
        }
    }
    check_argv(
        Context {
            cwd: cwd.as_deref().unwrap_or(ctx.cwd),
            ..ctx
        },
        &args[args.len() - rest.len()..],
    )
}

#[derive(Default)]
struct Segment {
    words: Vec<String>,
    redirects: Vec<(bool, String)>,
    and_then: bool,
}

// Parse only literal words. Reject expansion syntax instead of predicting its
// result. Keep operators separate even when adjacent to an unquoted word.
fn parse(ctx: Context<'_>, line: &str) -> Result<Vec<Segment>, GuardrailViolation> {
    let deny = || ctx.deny("shell syntax");
    let malformed = || GuardrailViolation::InvalidCommand {
        command: ctx.raw.to_owned(),
        reason: "unterminated quote or missing command or redirection operand".into(),
    };
    let mut chars = line.chars().peekable();
    let mut segments = Vec::new();
    let mut segment = Segment::default();
    let mut redirect = None;
    while let Some(&ch) = chars.peek() {
        match ch {
            ' ' | '\t' => {
                chars.next();
            }
            ';' | '&' | '|' => {
                chars.next();
                if segment.words.is_empty() || redirect.is_some() || segments.len() >= 64 {
                    return Err(deny());
                }
                if ch == '&' {
                    chars.next_if_eq(&'&').ok_or_else(deny)?;
                    segment.and_then = true;
                }
                if ch == '|' {
                    chars.next_if_eq(&'|');
                }
                segments.push(std::mem::take(&mut segment));
            }
            '<' | '>' => {
                chars.next();
                if redirect.is_some() {
                    return Err(deny());
                }
                if ch == '>' {
                    chars.next_if_eq(&'>');
                }
                redirect = Some(ch == '>');
            }
            _ => {
                let mut word = String::new();
                let mut quote = None;
                let mut literal = true;
                while let Some(&c) = chars.peek() {
                    if quote.is_none() && matches!(c, ' ' | '\t' | '<' | '>' | ';' | '|' | '&') {
                        break;
                    }
                    chars.next();
                    literal &= !matches!(c, '\\' | '\'' | '"');
                    match (quote, c) {
                        (_, '\0') => return Err(deny()),
                        (Some(q), _) if q == c => quote = None,
                        (Some('\''), _) => word.push(c),
                        (None, '\'' | '"') => quote = Some(c),
                        (_, '$' | '`') => return Err(deny()),
                        (
                            None,
                            '*' | '?' | '[' | ']' | '~' | '#' | '(' | ')' | '{' | '}' | '!' | '\n'
                            | '\r',
                        ) => return Err(deny()),
                        (_, '\\') => {
                            let next = chars.next().ok_or_else(deny)?;
                            if next.is_control() {
                                return Err(deny());
                            }
                            if quote.is_some() && !matches!(next, '"' | '\\' | '$' | '`') {
                                word.push('\\');
                            }
                            word.push(next);
                        }
                        _ => word.push(c),
                    }
                }
                if quote.is_some() {
                    return Err(malformed());
                }
                if let Some(write) = redirect.take() {
                    segment.redirects.push((write, word));
                } else if literal
                    && !word.is_empty()
                    && word.bytes().all(|b| b.is_ascii_digit())
                    && matches!(chars.peek(), Some('>' | '<'))
                {
                    // File descriptor prefixes are not command operands.
                    if word == "2" && chars.clone().take(3).eq(">&1".chars()) {
                        chars.by_ref().take(3).for_each(drop);
                        if chars
                            .peek()
                            .is_some_and(|c| !matches!(c, ' ' | '\t' | ';' | '&' | '|'))
                        {
                            return Err(deny());
                        }
                    } else if !matches!(word.as_str(), "0" | "1" | "2") {
                        return Err(deny());
                    }
                } else {
                    segment.words.push(word);
                }
            }
        }
    }
    if segment.words.is_empty() || redirect.is_some() {
        return Err(malformed());
    }
    segments.push(segment);
    Ok(segments)
}

pub(super) fn inspect(ctx: Context<'_>, line: &str) -> Checked {
    let segments = parse(ctx, line)?;
    let mut dirs = vec![ctx.cwd.to_path_buf()];
    let success_chain = segments[..segments.len() - 1].iter().all(|s| s.and_then);
    for seg in &segments {
        let mut next = Vec::new();
        let words = assignments(ctx, &seg.words)?;
        for cwd in &dirs {
            let here = Context { cwd, ..ctx };
            for (write, path) in &seg.redirects {
                if path == "/dev/null" {
                    continue;
                }
                if *write {
                    here.write(path)?;
                } else {
                    here.read(path)?;
                }
            }
            if let [cmd, target] = words {
                if cmd == "cd" && !target.starts_with('-') {
                    let dir = directory(here, target)?;
                    if !next.contains(&dir) {
                        next.push(dir);
                    }
                    continue;
                }
            }
            check_argv(here, words)?;
        }
        if !next.is_empty() {
            // A failed cd preserves cwd. Drop that possibility only when
            // the entire remaining suffix depends on successful completion.
            if success_chain {
                dirs.clear();
            }
            for path in next {
                if !dirs.contains(&path) {
                    dirs.push(path);
                }
            }
            if dirs.len() > 16 {
                return Err(ctx.deny("too many working directories"));
            }
        }
    }
    Ok(())
}
