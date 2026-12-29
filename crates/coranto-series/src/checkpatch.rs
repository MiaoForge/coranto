use std::path::{Path, PathBuf};

use coranto_cli::CliRunner;
use coranto_core::{CheckpatchDiagnosticDto, CheckpatchSeverity, SeriesCheckpatchResponse};

use crate::error::SeriesError;
use crate::path::{base_cli_spec, resolve_confined_script, wrap_perl_helper_in_sandbox};
use crate::SeriesConfig;

pub const CHECKPATCH_REL_PATH: &str = "scripts/checkpatch.pl";

/// Runs `scripts/checkpatch.pl --strict --no-tree` against each formatted patch
/// file and aggregates structured diagnostics across the series.
pub async fn run_checkpatch(
    runner: &CliRunner,
    config: &SeriesConfig,
    canonical_worktree: &Path,
    patch_files: &[PathBuf],
) -> Result<SeriesCheckpatchResponse, SeriesError> {
    let script_path = if let Some(override_path) = &config.checkpatch_override {
        override_path.clone()
    } else {
        match resolve_confined_script(canonical_worktree, CHECKPATCH_REL_PATH)? {
            Some(path) => path,
            None => {
                return Ok(SeriesCheckpatchResponse {
                    available: false,
                    reason: Some(format!("{CHECKPATCH_REL_PATH} not found in worktree")),
                    patches_checked: 0,
                    error_count: 0,
                    warning_count: 0,
                    check_count: 0,
                    diagnostics: Vec::new(),
                });
            }
        }
    };

    let mut diagnostics = Vec::new();
    let mut error_count: u32 = 0;
    let mut warning_count: u32 = 0;
    let mut check_count: u32 = 0;

    for (idx, patch_path) in patch_files.iter().enumerate() {
        let patch_index = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        let spec = base_cli_spec(&config.perl_bin, canonical_worktree, config.timeout)
            .arg(&script_path)
            .args(["--strict", "--no-tree", "--"])
            .arg(patch_path);

        // Fail closed: run patch-controlled `checkpatch.pl` strictly inside `coranto-sandbox`.
        let prepared = wrap_perl_helper_in_sandbox(
            config,
            canonical_worktree,
            &spec,
            std::slice::from_ref(patch_path),
        )?;
        // checkpatch.pl returns exit code 0 (clean) or 1 (style diagnostics found).
        // Treat signals, any other exit code (e.g. 2/127/255), or exit code 1 with
        // zero parsed diagnostics as tool/sandbox execution failures.
        let output = runner.run(&prepared.cli_spec).await?;
        if output.signal.is_some() {
            let excerpt = format_failure_excerpt(&output.stderr, &output.stdout);
            let detail = if excerpt.is_empty() {
                format!("terminated by signal {:?}", output.signal)
            } else {
                format!("terminated by signal {:?}: {excerpt}", output.signal)
            };
            return Err(SeriesError::ToolFailed {
                tool: "checkpatch.pl".to_owned(),
                message: detail,
            });
        }
        if !matches!(output.exit_code, Some(0) | Some(1)) {
            let excerpt = format_failure_excerpt(&output.stderr, &output.stdout);
            let detail = if excerpt.is_empty() {
                format!("exited with code {:?}", output.exit_code)
            } else {
                format!("exited with code {:?}: {excerpt}", output.exit_code)
            };
            return Err(SeriesError::ToolFailed {
                tool: "checkpatch.pl".to_owned(),
                message: detail,
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let parsed = parse_checkpatch_output(patch_index, &stdout)?;
        if output.exit_code != Some(0) && parsed.is_empty() {
            let excerpt = format_failure_excerpt(&output.stderr, &output.stdout);
            let detail = if excerpt.is_empty() {
                "exited with code 1 and produced no diagnostics".to_owned()
            } else {
                format!("exited with code 1 and produced no diagnostics: {excerpt}")
            };
            return Err(SeriesError::ToolFailed {
                tool: "checkpatch.pl".to_owned(),
                message: detail,
            });
        }
        for diag in parsed {
            match diag.severity {
                CheckpatchSeverity::Error => error_count = error_count.saturating_add(1),
                CheckpatchSeverity::Warning => warning_count = warning_count.saturating_add(1),
                CheckpatchSeverity::Check => check_count = check_count.saturating_add(1),
            }
            diagnostics.push(diag);
        }
    }

    Ok(SeriesCheckpatchResponse {
        available: true,
        reason: None,
        patches_checked: u32::try_from(patch_files.len()).unwrap_or(u32::MAX),
        error_count,
        warning_count,
        check_count,
        diagnostics,
    })
}

/// Parses both standard multi-line and `--terse` output formats emitted by
/// `scripts/checkpatch.pl --strict`.
pub fn parse_checkpatch_output(
    patch_index: u32,
    stdout: &str,
) -> Result<Vec<CheckpatchDiagnosticDto>, SeriesError> {
    if stdout.as_bytes().contains(&b'\0') {
        return Err(SeriesError::ToolFailed {
            tool: "checkpatch.pl".to_owned(),
            message: "stdout contains NUL byte".to_owned(),
        });
    }

    let mut out: Vec<CheckpatchDiagnosticDto> = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }

        // Standard location line attached to the previous diagnostic:
        // `#12: FILE: kernel/sched/core.c:42:`
        if let Some((file, line_no)) = parse_file_location_line(line) {
            if let Some(last) = out.last_mut() {
                last.file = Some(file);
                last.line = Some(line_no);
            }
            continue;
        }

        // Terse line format: `0001-foo.patch:12: ERROR:RULE: message`
        if let Some((terse_line, rest)) = parse_terse_prefix(line) {
            if let Some(mut diag) = parse_severity_line(patch_index, rest) {
                if diag.line.is_none() {
                    diag.line = terse_line;
                }
                out.push(diag);
                continue;
            }
        }

        // Standard severity line: `ERROR:RULE: message` or `WARNING: message`
        if let Some(diag) = parse_severity_line(patch_index, line) {
            out.push(diag);
        }
    }

    Ok(out)
}

fn parse_severity_line(patch_index: u32, line: &str) -> Option<CheckpatchDiagnosticDto> {
    let (severity, rest) = if let Some(r) = line.strip_prefix("ERROR:") {
        (CheckpatchSeverity::Error, r)
    } else if let Some(r) = line.strip_prefix("WARNING:") {
        (CheckpatchSeverity::Warning, r)
    } else {
        let r = line.strip_prefix("CHECK:")?;
        (CheckpatchSeverity::Check, r)
    };

    let (rule, message) = match rest.split_once(':') {
        Some((candidate, msg))
            if !candidate.is_empty()
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
        {
            (Some(candidate.to_owned()), msg.trim().to_owned())
        }
        _ => (None, rest.trim().to_owned()),
    };

    Some(CheckpatchDiagnosticDto {
        patch_index,
        file: None,
        line: None,
        severity,
        rule,
        message,
    })
}

fn parse_file_location_line(line: &str) -> Option<(String, u32)> {
    let (_, after_file) = line.split_once("FILE:")?;
    let trimmed = after_file.trim().trim_end_matches(':');
    let (file, line_str) = trimmed.rsplit_once(':')?;
    let line_no = line_str.parse::<u32>().ok()?;
    let file_clean = file.trim();
    if file_clean.is_empty() {
        return None;
    }
    Some((file_clean.to_owned(), line_no))
}

fn format_failure_excerpt(stderr: &[u8], stdout: &[u8]) -> String {
    const MAX_EXCERPT_CHARS: usize = 512;
    let raw = if !stderr.iter().all(u8::is_ascii_whitespace) {
        stderr
    } else {
        stdout
    };
    let text = String::from_utf8_lossy(raw);
    let cleaned: String = text
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= MAX_EXCERPT_CHARS {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(MAX_EXCERPT_CHARS - 3).collect();
        out.push_str("...");
        out
    }
}

fn parse_terse_prefix(line: &str) -> Option<(Option<u32>, &str)> {
    let (left, right) = line.split_once(": ")?;
    if !(right.starts_with("ERROR:")
        || right.starts_with("WARNING:")
        || right.starts_with("CHECK:"))
    {
        return None;
    }
    let line_no = left
        .rsplit_once(':')
        .and_then(|(_, num)| num.parse::<u32>().ok());
    Some((line_no, right))
}
