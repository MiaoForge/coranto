use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use coranto_cli::{CliError, CliSpec};
use coranto_core::{GithubAuthAccountDto, GithubAuthStatusResponse, SwitchGithubAccountRequest};

use crate::error::HttpError;
use crate::server::AppState;

use super::{format_stderr_snippet, is_gh_auth_error, MAX_CLI_OUTPUT_BYTES};

fn validate_github_username(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 39
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(HttpError::bad_request(
            "invalid_github_username",
            "GitHub username must be 1-39 ASCII letters, digits, or hyphens",
        ));
    }
    Ok(trimmed.to_owned())
}

fn validate_github_host(raw: &str) -> Result<String, HttpError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err(HttpError::bad_request(
            "invalid_github_host",
            "GitHub hostname must contain only ASCII letters, digits, dots, or hyphens",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Parses `gh auth status` output (without exposing any token values) into
/// structured GitHub accounts.
pub fn parse_gh_auth_status(output: &str) -> Vec<GithubAuthAccountDto> {
    let mut accounts: Vec<GithubAuthAccountDto> = Vec::new();
    let mut current_host = "github.com".to_owned();
    let mut saw_explicit_active = false;

    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Top-level hostname heading (e.g. `github.com`, `ghe.example.com`).
        if !raw_line.starts_with(' ')
            && !raw_line.starts_with('\t')
            && !trimmed.contains(' ')
            && trimmed.contains('.')
        {
            current_host = trimmed.to_owned();
            continue;
        }

        // Account line:
        //   `✓ Logged in to github.com account ChenMiaoi (...)`
        //   `✓ Logged in to github.com as ChenMiaoi (...)`
        if let Some(after) = trimmed
            .find("Logged in to ")
            .map(|idx| &trimmed[idx + "Logged in to ".len()..])
        {
            let tokens: Vec<&str> = after.split_whitespace().collect();
            if tokens.len() >= 3 && (tokens[1] == "account" || tokens[1] == "as") {
                let host = tokens[0].to_owned();
                let username = tokens[2]
                    .trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '\'' | '"'))
                    .to_owned();
                if !username.is_empty() {
                    current_host = host.clone();
                    accounts.push(GithubAuthAccountDto {
                        host,
                        username,
                        active: false,
                        protocol: None,
                        scopes: Vec::new(),
                    });
                }
            }
            continue;
        }

        let Some(current) = accounts.last_mut() else {
            continue;
        };

        let detail = trimmed
            .trim_start_matches('-')
            .trim_start_matches('✓')
            .trim();
        if let Some(val) = detail.strip_prefix("Active account:") {
            saw_explicit_active = true;
            current.active = val.trim().eq_ignore_ascii_case("true");
        } else if let Some(val) = detail.strip_prefix("Git operations protocol:") {
            let proto = val.trim();
            if !proto.is_empty() {
                current.protocol = Some(proto.to_owned());
            }
        } else if let Some(val) = detail.strip_prefix("Token scopes:") {
            let scopes: Vec<String> = val
                .split(',')
                .map(|s| s.trim().trim_matches('\'').trim_matches('"').to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            current.scopes = scopes;
        }
    }

    // Older `gh` versions only support a single account per host and omit
    // the `- Active account:` line; mark that account active automatically.
    if !saw_explicit_active && accounts.len() == 1 {
        accounts[0].active = true;
    }

    // Preserve current host if no accounts were parsed.
    let _ = current_host;
    accounts
}

async fn query_github_auth_status(state: &AppState) -> GithubAuthStatusResponse {
    let spec = CliSpec::new(&state.runtime.gh_bin)
        .args(["auth", "status"])
        .timeout(state.runtime.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    match state.runtime.cli_runner.run(&spec).await {
        Ok(output) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let accounts = parse_gh_auth_status(&combined);
            let active_account = accounts
                .iter()
                .find(|a| a.active)
                .map(|a| a.username.clone());
            GithubAuthStatusResponse {
                gh_available: true,
                accounts,
                active_account,
                error: None,
            }
        }
        Err(CliError::Spawn { source, .. }) => GithubAuthStatusResponse {
            gh_available: false,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!(
                "GitHub CLI (`gh`) is unavailable ({source}). Install `gh` or configure `--gh-bin`."
            )),
        },
        Err(CliError::NonZeroExit { stdout, stderr, .. }) => {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            let accounts = parse_gh_auth_status(&combined);
            let active_account = accounts
                .iter()
                .find(|a| a.active)
                .map(|a| a.username.clone());
            let error = if !accounts.is_empty() {
                None
            } else if is_gh_auth_error(&stderr, &stdout) {
                Some(
                    "GitHub CLI is not authenticated. Run `gh auth login` in your terminal."
                        .to_owned(),
                )
            } else {
                let snippet = format_stderr_snippet(&stderr);
                Some(if snippet.is_empty() {
                    "Failed to inspect GitHub CLI authentication status.".to_owned()
                } else {
                    snippet
                })
            };
            GithubAuthStatusResponse {
                gh_available: true,
                accounts,
                active_account,
                error,
            }
        }
        Err(CliError::Timeout { timeout, .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!("`gh auth status` timed out after {timeout:?}.")),
        },
        Err(CliError::Cancelled { .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some("`gh auth status` was cancelled.".to_owned()),
        },
        Err(CliError::Io { source, .. }) => GithubAuthStatusResponse {
            gh_available: true,
            accounts: Vec::new(),
            active_account: None,
            error: Some(format!("I/O error running `gh auth status`: {source}")),
        },
    }
}

/// `GET /api/v1/auth/github`
///
/// Inspects the local `gh` CLI authentication status and returns configured
/// GitHub accounts (with active status, protocol, and scopes, never tokens).
pub async fn get_github_auth_status_handler(
    State(state): State<AppState>,
) -> Result<Json<GithubAuthStatusResponse>, HttpError> {
    Ok(Json(query_github_auth_status(&state).await))
}

/// `POST /api/v1/auth/github/switch`
///
/// Switches the active GitHub CLI account via `gh auth switch --hostname <host> --user <username>`
/// and returns the refreshed authentication status.
pub async fn switch_github_account_handler(
    State(state): State<AppState>,
    Json(req): Json<SwitchGithubAccountRequest>,
) -> Result<Json<GithubAuthStatusResponse>, HttpError> {
    let username = validate_github_username(&req.username)?;
    let host = match req.host.as_deref() {
        Some(raw) if !raw.trim().is_empty() => validate_github_host(raw)?,
        _ => "github.com".to_owned(),
    };

    let spec = CliSpec::new(&state.runtime.gh_bin)
        .args([
            "auth",
            "switch",
            "--hostname",
            host.as_str(),
            "--user",
            username.as_str(),
        ])
        .timeout(state.runtime.cli_timeout)
        .max_output_bytes(MAX_CLI_OUTPUT_BYTES);

    state
        .runtime
        .cli_runner
        .run(&spec)
        .await
        .map_err(|err| match err {
            CliError::Spawn { source, .. } => HttpError::service_unavailable(
                "gh_unavailable",
                format!("GitHub CLI (`gh`) is unavailable ({source})."),
            ),
            CliError::NonZeroExit { stderr, .. } => {
                let snippet = format_stderr_snippet(&stderr);
                HttpError::with_status(
                    StatusCode::BAD_GATEWAY,
                    "gh_switch_failed",
                    if snippet.is_empty() {
                        format!("Failed to switch GitHub account to `{username}`.")
                    } else {
                        format!("Failed to switch GitHub account to `{username}`: {snippet}")
                    },
                )
            }
            CliError::Timeout { timeout, .. } => HttpError::with_status(
                StatusCode::GATEWAY_TIMEOUT,
                "gh_timeout",
                format!("`gh auth switch` timed out after {timeout:?}."),
            ),
            CliError::Cancelled { .. } => {
                HttpError::service_unavailable("gh_cancelled", "`gh auth switch` was cancelled.")
            }
            CliError::Io { source, .. } => HttpError::with_status(
                StatusCode::BAD_GATEWAY,
                "gh_io_error",
                format!("I/O error running `gh auth switch`: {source}"),
            ),
        })?;

    tracing::info!(
        component = "github_auth",
        host = %host,
        username = %username,
        "switched active GitHub CLI account"
    );

    Ok(Json(query_github_auth_status(&state).await))
}
