use std::ffi::OsStr;

/// Canonical environment variable names unconditionally stripped from agent,
/// sandbox, build, and worktree subprocesses.
pub const SCRUBBED_ENV_KEYS: &[&str] = &[
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GH_CONFIG_DIR",
    "GITHUB_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITHUB_PAT",
    "GL_TOKEN",
    "GITLAB_TOKEN",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "GPG_AGENT_INFO",
    "GNUPGHOME",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SEND_EMAIL_PASSWORD",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "NETRC",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "CORANTO_SESSION_SECRET",
    "CORANTO_BOOTSTRAP_SECRET",
    "CORANTO_BOOTSTRAP_SECRET_FILE",
];

/// Canonical environment variable prefixes unconditionally stripped from agent,
/// sandbox, build, and worktree subprocesses.
pub const SCRUBBED_ENV_PREFIXES: &[&str] = &[
    "SMTP_",
    "SMTPS_",
    "GIT_SMTP_",
    "GIT_SEND_EMAIL_",
    "MSMTP_",
    "SENDEMAIL_",
    "MAIL_",
    "SENDMAIL_",
    "AWS_",
    "GIT_CONFIG_KEY_",
    "GIT_CONFIG_VALUE_",
];

/// Returns `true` when `key` carries credentials, signing agents, mail transport
/// configuration, or git config overrides that must never reach subprocesses.
///
/// Comparison is ASCII case-insensitive so lowercase variants such as
/// `smtp_password` or `gh_token` cannot bypass the filter.
pub fn is_sensitive_env_key(key: &OsStr) -> bool {
    is_sensitive_env_bytes(key.as_encoded_bytes())
}

/// String convenience wrapper around [`is_sensitive_env_key`].
pub fn is_sensitive_env_key_str(key: &str) -> bool {
    is_sensitive_env_bytes(key.as_bytes())
}

fn is_sensitive_env_bytes(bytes: &[u8]) -> bool {
    let upper = bytes.to_ascii_uppercase();

    if SCRUBBED_ENV_KEYS
        .iter()
        .any(|blocked| upper.as_slice() == blocked.as_bytes())
    {
        return true;
    }

    if SCRUBBED_ENV_PREFIXES
        .iter()
        .any(|prefix| upper.starts_with(prefix.as_bytes()))
    {
        return true;
    }

    if upper.ends_with(b"ASKPASS") {
        return true;
    }

    upper.starts_with(b"CORANTO_") && (upper.ends_with(b"_TOKEN") || upper.ends_with(b"_SECRET"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_canonical_sensitive_env_keys_case_insensitively() {
        for key in [
            "GH_TOKEN",
            "gh_token",
            "GH_ENTERPRISE_TOKEN",
            "GH_CONFIG_DIR",
            "GITHUB_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GITHUB_PAT",
            "GL_TOKEN",
            "GITLAB_TOKEN",
            "SSH_AUTH_SOCK",
            "SSH_AGENT_PID",
            "GPG_AGENT_INFO",
            "GNUPGHOME",
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "SUDO_ASKPASS",
            "my_askpass",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_1",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "NETRC",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "SMTP_HOST",
            "smtp_password",
            "SMTPS_USER",
            "GIT_SMTP_SERVER",
            "git_smtp_pass",
            "GIT_SEND_EMAIL_PASSWORD",
            "GIT_SEND_EMAIL_SMTP_USER",
            "MSMTP_PASSWORD",
            "SENDEMAIL_SMTPPASS",
            "MAIL_FROM",
            "SENDMAIL_PATH",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "CORANTO_SESSION_SECRET",
            "CORANTO_BOOTSTRAP_SECRET",
            "CORANTO_BOOTSTRAP_SECRET_FILE",
            "CORANTO_APPROVAL_TOKEN",
            "CORANTO_CUSTOM_SECRET",
        ] {
            assert!(
                is_sensitive_env_key(OsStr::new(key)),
                "expected `{key}` to be sensitive"
            );
            assert!(
                is_sensitive_env_key_str(key),
                "expected `{key}` to be sensitive"
            );
        }

        for safe in ["PATH", "HOME", "LANG", "TERM", "CARGO_HOME", "RUST_LOG"] {
            assert!(
                !is_sensitive_env_key(OsStr::new(safe)),
                "expected `{safe}` to remain allowed"
            );
        }
    }
}
