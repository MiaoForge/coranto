use std::collections::BTreeMap;
use std::path::Path;

use coranto_cli::CliRunner;
use coranto_core::{SeriesMaintainersResponse, SeriesRecipientDto};

use crate::error::SeriesError;
use crate::path::{base_cli_spec, resolve_confined_script, wrap_perl_helper_in_sandbox};
use crate::SeriesConfig;

pub const GET_MAINTAINER_REL_PATH: &str = "scripts/get_maintainer.pl";

/// Runs `scripts/get_maintainer.pl` (strictly confined inside `worktree_path`
/// unless explicitly overridden via Rust [`SeriesConfig::get_maintainer_override`])
/// on `patch_files` and parses deduplicated `To` and `Cc` recipients.
pub async fn run_get_maintainer(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    patch_files: &[std::path::PathBuf],
) -> Result<SeriesMaintainersResponse, SeriesError> {
    let script_path = if let Some(override_path) = &config.get_maintainer_override {
        override_path.clone()
    } else {
        match resolve_confined_script(canonical_worktree, GET_MAINTAINER_REL_PATH)? {
            Some(path) => path,
            None => {
                return Ok(SeriesMaintainersResponse {
                    available: false,
                    reason: Some(format!("{GET_MAINTAINER_REL_PATH} not found in worktree")),
                    to: Vec::new(),
                    cc: Vec::new(),
                    raw_count: 0,
                });
            }
        }
    };

    if patch_files.is_empty() {
        return Ok(SeriesMaintainersResponse {
            available: true,
            reason: None,
            to: Vec::new(),
            cc: Vec::new(),
            raw_count: 0,
        });
    }

    let mut spec = base_cli_spec(&config.perl_bin, canonical_worktree, config.timeout)
        .arg(&script_path)
        .arg("--");
    for patch in patch_files {
        spec = spec.arg(patch);
    }

    // Fail closed: run patch-controlled `get_maintainer.pl` strictly inside `coranto-sandbox`.
    let prepared = wrap_perl_helper_in_sandbox(config, canonical_worktree, &spec, patch_files)?;
    let output = runner.run(&prepared.cli_spec).await?;
    if !output.success() {
        let stderr = output.stderr_lossy().trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit_code={:?}", output.exit_code)
        } else {
            stderr
        };
        return Err(SeriesError::ToolFailed {
            tool: "get_maintainer.pl".to_owned(),
            message: detail,
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_get_maintainer_output(&stdout)
}

/// Parses stdout from `scripts/get_maintainer.pl` into deduplicated `To`
/// (maintainers) and `Cc` (lists, reviewers, commit signers) recipients.
///
/// Fails closed if NUL bytes, bare carriage returns, or header-injection
/// control characters appear in any recipient line.
pub fn parse_get_maintainer_output(stdout: &str) -> Result<SeriesMaintainersResponse, SeriesError> {
    if stdout.as_bytes().contains(&b'\0') {
        return Err(SeriesError::HeaderInjection {
            source_name: "get_maintainer.pl".to_owned(),
            reason: "stdout contains NUL byte".to_owned(),
        });
    }

    // Reject Unicode line separators (`U+0085`, `U+2028`, `U+2029`) and bare CR.
    if stdout
        .chars()
        .any(|c| matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(SeriesError::HeaderInjection {
            source_name: "get_maintainer.pl".to_owned(),
            reason: "stdout contains Unicode line separator".to_owned(),
        });
    }
    let bytes = stdout.as_bytes();
    if bytes
        .iter()
        .enumerate()
        .any(|(idx, &b)| b == b'\r' && bytes.get(idx + 1) != Some(&b'\n'))
    {
        return Err(SeriesError::HeaderInjection {
            source_name: "get_maintainer.pl".to_owned(),
            reason: "stdout contains bare CR character".to_owned(),
        });
    }

    struct Acc {
        recipient: SeriesRecipientDto,
        is_to: bool,
    }

    let mut seen: BTreeMap<String, Acc> = BTreeMap::new();
    let mut raw_count: u32 = 0;

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        if line.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(SeriesError::HeaderInjection {
                source_name: "get_maintainer.pl".to_owned(),
                reason: format!("recipient line contains control character: `{line}`"),
            });
        }

        let (addr_part, roles) = split_address_and_roles(line);
        let (name, email) = parse_name_and_email(addr_part)?;
        let key = email.to_ascii_lowercase();
        let formatted = match &name {
            Some(display) if !display.is_empty() => format!("{display} <{email}>"),
            _ => email.clone(),
        };
        let is_to = roles.iter().any(|r| is_maintainer_role(r));

        raw_count = raw_count.saturating_add(1);
        if let Some(existing) = seen.get_mut(&key) {
            existing.is_to |= is_to;
            if existing.recipient.name.is_none() && name.is_some() {
                existing.recipient.name = name;
                existing.recipient.formatted = formatted;
            }
            for role in roles {
                if !existing.recipient.roles.contains(&role) {
                    existing.recipient.roles.push(role);
                }
            }
        } else {
            seen.insert(
                key,
                Acc {
                    recipient: SeriesRecipientDto {
                        name,
                        email,
                        formatted,
                        roles,
                    },
                    is_to,
                },
            );
        }
    }

    let mut to = Vec::new();
    let mut cc = Vec::new();
    for acc in seen.into_values() {
        if acc.is_to {
            to.push(acc.recipient);
        } else {
            cc.push(acc.recipient);
        }
    }

    Ok(SeriesMaintainersResponse {
        available: true,
        reason: None,
        to,
        cc,
        raw_count,
    })
}

fn split_address_and_roles(line: &str) -> (&str, Vec<String>) {
    if let Some(open) = line.rfind('(') {
        if line.ends_with(')') && open > 0 && line.as_bytes()[open - 1].is_ascii_whitespace() {
            let addr = line[..open].trim();
            let inner = line[open + 1..line.len() - 1].trim();
            let roles = inner
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            return (addr, roles);
        }
    }
    (line, Vec::new())
}

fn parse_name_and_email(raw: &str) -> Result<(Option<String>, String), SeriesError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('-') {
        return Err(SeriesError::HeaderInjection {
            source_name: "get_maintainer.pl".to_owned(),
            reason: format!("recipient must not start with '-': `{trimmed}`"),
        });
    }
    let (name, email) = if let Some(lt) = trimmed.find('<') {
        if !trimmed.ends_with('>')
            || trimmed.bytes().filter(|&b| b == b'<').count() != 1
            || trimmed.bytes().filter(|&b| b == b'>').count() != 1
        {
            return Err(SeriesError::HeaderInjection {
                source_name: "get_maintainer.pl".to_owned(),
                reason: format!("malformed angle-bracket address: `{trimmed}`"),
            });
        }
        let email = trimmed[lt + 1..trimmed.len() - 1].trim();
        let display = trimmed[..lt].trim();
        let name = if display.is_empty() {
            None
        } else {
            if !is_valid_display_name(display) {
                return Err(SeriesError::HeaderInjection {
                    source_name: "get_maintainer.pl".to_owned(),
                    reason: format!("malformed display name: `{display}`"),
                });
            }
            Some(display.to_owned())
        };
        (name, email)
    } else {
        (None, trimmed)
    };

    if !is_valid_email(email) {
        return Err(SeriesError::HeaderInjection {
            source_name: "get_maintainer.pl".to_owned(),
            reason: format!("invalid email address `{email}`"),
        });
    }

    Ok((name, email.to_owned()))
}

/// Validates either a balanced quoted RFC 5322 display name (`"Doe, Alice"`)
/// or an unquoted phrase free of `,`, `;`, `@`, `<`, `>`, `"`, control chars,
/// Unicode line separators, and leading `-`.
pub(crate) fn is_valid_display_name(display: &str) -> bool {
    if display.is_empty() || display.starts_with('-') {
        return false;
    }
    if display
        .chars()
        .any(|c| matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    if display.starts_with('"') {
        let Some(inner) = display
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        else {
            return false;
        };
        let mut escaped = false;
        for b in inner.bytes() {
            if b < 0x20 || b == 0x7f {
                return false;
            }
            if escaped {
                escaped = false;
                continue;
            }
            match b {
                b'\\' => escaped = true,
                b'"' => return false,
                _ => {}
            }
        }
        return !escaped;
    }
    !display
        .bytes()
        .any(|b| matches!(b, b',' | b';' | b'@' | b'<' | b'>' | b'"') || b < 0x20 || b == 0x7f)
}

pub(crate) fn is_valid_email(email: &str) -> bool {
    if email.is_empty()
        || email.starts_with('-')
        || email.bytes().any(|b| {
            b.is_ascii_whitespace()
                || matches!(b, b',' | b';' | b'<' | b'>' | b'"' | b'\r' | b'\n' | b'\0')
                || b < 0x20
                || b == 0x7f
        })
        || email
            .chars()
            .any(|c| matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

fn is_maintainer_role(role: &str) -> bool {
    let lower = role.to_ascii_lowercase();
    lower.starts_with("maintainer")
        || lower.starts_with("chief maintainer")
        || lower.starts_with("supporter")
}
