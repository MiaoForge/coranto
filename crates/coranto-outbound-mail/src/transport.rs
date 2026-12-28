use std::path::Path;

use coranto_cli::CliSpec;
use coranto_core::OutboundMailTransport;

use crate::error::OutboundMailError;
use crate::format::PreparedMessage;
use crate::service::OutboundMailConfig;

const MAX_SANITIZED_OUTPUT_BYTES: usize = 4096;

/// Builds a strict, config-isolated, flag-injection-safe [`CliSpec`] for
/// delivering a single RFC 2822 `.eml` file via `git send-email`.
///
/// Verified against real `/usr/lib/git-core/git-send-email`:
/// - Isolation is enforced by explicit CLI flags (`--to=`/`--no-to`,
///   `--cc=`/`--no-cc`, `--no-bcc`, `--no-header-cmd`, `--to-cmd=true`,
///   `--cc-cmd=true`, `--suppress-from`, `--suppress-cc=all`) together with
///   `-c` config overrides before `send-email` (notably
///   `-c sendemail.aliasfiletype= -c sendemail.aliasesfile=` to disable
///   mutt/mailrc alias hijacking and `-c sendemail.suppressfrom=true` /
///   `-c sendemail.signedoffbycc=false` / `-c sendemail.signedoffcc=false`).
/// - Real `git send-email` rejects unknown `--no-to-cmd` / `--no-cc-cmd` options
///   and treats `-c sendemail.toCmd=` as an empty shell command unless overridden
///   with `--to-cmd=true` / `--cc-cmd=true`.
/// - Real `git send-email` treats `-- <file>` as `format-patch` revision syntax
///   (failing outside a repo or for raw `.eml` files), so we pass the validated
///   absolute path (never starting with `-`) and run with `cwd` set to the
///   private temp directory so repo-local `.git/config` cannot interfere.
pub fn build_transport_spec(
    config: &OutboundMailConfig,
    transport: OutboundMailTransport,
    msg: &PreparedMessage,
    file_path: &Path,
) -> Result<CliSpec, OutboundMailError> {
    if transport != OutboundMailTransport::GitSendEmail {
        return Err(OutboundMailError::UnsupportedTransportForRawEml(
            "use build_b4_send_spec with a prepared b4 prep worktree".to_owned(),
        ));
    }

    let path_str = file_path.to_string_lossy();
    if path_str.is_empty() || path_str.starts_with('-') || !file_path.is_absolute() {
        return Err(OutboundMailError::FlagInjection {
            field: "file_path".to_owned(),
            reason: "message file path must be absolute and must not start with `-`".to_owned(),
        });
    }

    let mut spec = CliSpec::new(&config.git_bin)
        .args([
            "-c",
            "sendemail.to=",
            "-c",
            "sendemail.cc=",
            "-c",
            "sendemail.bcc=",
            "-c",
            "sendemail.toCmd=",
            "-c",
            "sendemail.ccCmd=",
            "-c",
            "sendemail.headerCmd=",
            "-c",
            "sendemail.suppresscc=all",
            "-c",
            "sendemail.suppressfrom=true",
            "-c",
            "sendemail.aliasfiletype=",
            "-c",
            "sendemail.aliasesfile=",
            "-c",
            "sendemail.signedoffbycc=false",
            "-c",
            "sendemail.signedoffcc=false",
            "-c",
            "sendemail.confirm=never",
            "-c",
            "sendemail.chainreplyto=false",
            "-c",
            "sendemail.annotate=false",
            "send-email",
            "--confirm=never",
            "--suppress-cc=all",
            "--suppress-from",
            "--no-bcc",
            "--no-header-cmd",
            "--no-thread",
            "--no-chain-reply-to",
            "--no-annotate",
            "--to-cmd=true",
            "--cc-cmd=true",
        ])
        .timeout(config.timeout);

    if let Some(parent) = file_path.parent() {
        spec = spec.cwd(parent);
    }

    if msg.to.is_empty() {
        spec = spec.arg("--no-to");
    } else {
        for (idx, addr) in msg.to.iter().enumerate() {
            ensure_safe_cli_recipient(&format!("to[{idx}]"), addr)?;
            spec = spec.arg(format!("--to={addr}"));
        }
    }

    if msg.cc.is_empty() {
        spec = spec.arg("--no-cc");
    } else {
        for (idx, addr) in msg.cc.iter().enumerate() {
            ensure_safe_cli_recipient(&format!("cc[{idx}]"), addr)?;
            spec = spec.arg(format!("--cc={addr}"));
        }
    }

    spec = spec.arg(file_path.as_os_str());
    Ok(spec)
}

/// Builds a [`CliSpec`] for real `b4 send` executed inside a prepared
/// `b4 prep` worktree directory.
///
/// Never passes `git send-email` flags (`--confirm=never`, `--suppress-cc=all`,
/// `--to=`, `--cc=`) or raw `.eml` paths to `b4 send`. Supplies `b"\n"` on stdin
/// so `b4 v0.14.x`'s `input('Press Enter to proceed or Ctrl-C to abort')`
/// confirmation prompt completes cleanly in unattended daemon execution AFTER
/// Coranto's own human-confirmed `approval_token` has been consumed.
pub fn build_b4_send_spec(
    config: &OutboundMailConfig,
    worktree_dir: &Path,
) -> Result<CliSpec, OutboundMailError> {
    if !worktree_dir.is_dir() {
        return Err(OutboundMailError::UnsupportedTransportForRawEml(format!(
            "prepared b4 worktree directory `{}` does not exist or is not a directory",
            worktree_dir.display()
        )));
    }
    Ok(CliSpec::new(&config.b4_bin)
        .cwd(worktree_dir)
        .args(["send", "--no-sign", "--no-trailer-to-cc"])
        .stdin_bytes(b"\n")
        .timeout(config.timeout))
}

/// Builds a [`CliSpec`] for `b4 send -o <output_dir>` inside a prepared
/// `b4 prep` worktree directory so generated RFC 2822 messages can be strictly
/// compared against the approved payload BEFORE consuming the `approval_token`.
pub fn build_b4_output_spec(
    config: &OutboundMailConfig,
    worktree_dir: &Path,
    output_dir: &Path,
) -> Result<CliSpec, OutboundMailError> {
    if !worktree_dir.is_dir() {
        return Err(OutboundMailError::UnsupportedTransportForRawEml(format!(
            "prepared b4 worktree directory `{}` does not exist or is not a directory",
            worktree_dir.display()
        )));
    }
    if !output_dir.is_dir() {
        return Err(OutboundMailError::MessageFormatting(format!(
            "b4 output directory `{}` does not exist or is not a directory",
            output_dir.display()
        )));
    }
    Ok(CliSpec::new(&config.b4_bin)
        .cwd(worktree_dir)
        .args(["send", "--no-sign", "--no-trailer-to-cc", "-o"])
        .arg(output_dir.as_os_str())
        .timeout(config.timeout))
}

fn ensure_safe_cli_recipient(field: &str, addr: &str) -> Result<(), OutboundMailError> {
    if addr.is_empty()
        || addr.starts_with('-')
        || addr
            .bytes()
            .any(|b| matches!(b, b'\r' | b'\n' | b'\0') || b < 0x20 || b == 0x7f)
        || addr
            .chars()
            .any(|c| matches!(c, '\u{0085}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(OutboundMailError::FlagInjection {
            field: field.to_owned(),
            reason: "recipient rejected before building transport CLI args".to_owned(),
        });
    }
    Ok(())
}

/// Strips control characters, redacts credential-bearing lines, and bounds
/// transport stdout/stderr before persisting to SQLite or `audit_log`.
pub fn sanitize_transport_output(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut lines = Vec::new();

    for line in text.lines() {
        let cleaned: String = line
            .chars()
            .filter(|&c| c == '\t' || !c.is_control())
            .collect();
        if line_looks_sensitive(&cleaned) {
            lines.push("[REDACTED]".to_owned());
        } else {
            lines.push(cleaned);
        }
    }

    let joined = lines.join("\n");
    truncate_utf8(&joined, MAX_SANITIZED_OUTPUT_BYTES)
}

fn line_looks_sensitive(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const NEEDLES: &[&str] = &[
        "smtppass",
        "smtp_pass",
        "smtpuser",
        "smtp_user",
        "smtp-auth",
        "password",
        "passwd",
        "pass=",
        "pass:",
        "pass ",
        "authorization:",
        "auth plain",
        "auth login",
        "auth cram-md5",
        "auth xoauth2",
        "bearer ",
        "ghp_",
        "github_pat_",
        "glpat-",
        "token=",
        "token:",
        "secret=",
        "secret:",
        "api_key=",
        "api_key:",
        "api-key:",
        "apikey=",
        "credential",
    ];
    NEEDLES.iter().any(|needle| lower.contains(needle))
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...(truncated)", &input[..end])
}
