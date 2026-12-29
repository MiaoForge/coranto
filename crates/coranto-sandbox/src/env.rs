use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;

/// Environment variable names unconditionally stripped from sandboxed child processes.
pub const STRIPPED_ENV_KEYS: &[&str] = &[
    "GH_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GH_CONFIG_DIR",
    "GITHUB_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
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

/// Environment variable name prefixes unconditionally stripped from sandboxed child processes.
pub const STRIPPED_ENV_PREFIXES: &[&str] = &[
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

const PROTECTED_GIT_CONFIG_NOSYSTEM: &str = "GIT_CONFIG_NOSYSTEM";

/// Returns `true` when `key` carries credentials, signing agents, mail transport
/// configuration, or git config overrides that must never reach sandboxed agents.
///
/// Comparison is ASCII case-insensitive so lowercase variants such as
/// `smtp_password` or `gh_token` cannot bypass the filter.
pub fn is_sensitive_env_key(key: &OsStr) -> bool {
    let bytes = key.as_encoded_bytes();
    let upper = bytes.to_ascii_uppercase();

    if STRIPPED_ENV_KEYS
        .iter()
        .any(|blocked| upper.as_slice() == blocked.as_bytes())
    {
        return true;
    }

    if STRIPPED_ENV_PREFIXES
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

fn is_protected_invariant_key(key: &OsStr) -> bool {
    key.as_encoded_bytes().to_ascii_uppercase().as_slice()
        == PROTECTED_GIT_CONFIG_NOSYSTEM.as_bytes()
}

/// Sanitized environment snapshot intended to be passed via `env_clear()` plus
/// explicit allowlist bindings so no ambient credential can leak after build time.
#[derive(Debug, Clone, Default)]
pub struct SanitizedEnv {
    vars: BTreeMap<OsString, OsString>,
    stripped_keys: BTreeSet<String>,
}

impl SanitizedEnv {
    /// Captures the current process environment, physically strips all sensitive
    /// keys, and records only stripped key names (never secret values).
    pub fn from_current_env() -> Self {
        Self::from_pairs(std::env::vars_os())
    }

    /// Builds a sanitized environment from an explicit iterator of key/value pairs.
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        let mut vars = BTreeMap::new();
        let mut stripped_keys = BTreeSet::new();

        for (raw_key, raw_val) in pairs {
            let key = raw_key.into();
            if is_sensitive_env_key(&key) {
                stripped_keys.insert(key.to_string_lossy().into_owned());
            } else if is_protected_invariant_key(&key) {
                // Always pin GIT_CONFIG_NOSYSTEM=1 below; drop caller overrides.
                continue;
            } else {
                vars.insert(key, raw_val.into());
            }
        }

        // Prevent system-wide gitconfig (which may contain sendemail.* or
        // credential.* helpers) from influencing git inside the sandbox.
        vars.insert(
            OsString::from(PROTECTED_GIT_CONFIG_NOSYSTEM),
            OsString::from("1"),
        );

        Self {
            vars,
            stripped_keys,
        }
    }

    /// Sets an environment variable only if its key is neither blocked by the
    /// strip policy nor a protected invariant (`GIT_CONFIG_NOSYSTEM`).
    ///
    /// Returns `true` if inserted, `false` if rejected.
    pub fn insert(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> bool {
        let key = key.into();
        if is_sensitive_env_key(&key) {
            self.stripped_keys
                .insert(key.to_string_lossy().into_owned());
            return false;
        }
        if is_protected_invariant_key(&key) {
            return false;
        }
        self.vars.insert(key, value.into());
        true
    }

    /// Re-applies mandatory sandbox environment invariants (`GIT_CONFIG_NOSYSTEM=1`,
    /// `TMPDIR`, `TMP`, `TEMP`) so callers cannot override or clear them.
    pub fn enforce_invariants(&mut self, temp_dir: &Path) {
        self.vars
            .retain(|k, _| !is_protected_invariant_key(k) && !is_sensitive_env_key(k));
        self.vars.insert(
            OsString::from(PROTECTED_GIT_CONFIG_NOSYSTEM),
            OsString::from("1"),
        );
        let val = temp_dir.as_os_str().to_os_string();
        self.vars.insert(OsString::from("TMPDIR"), val.clone());
        self.vars.insert(OsString::from("TMP"), val.clone());
        self.vars.insert(OsString::from("TEMP"), val);
    }

    /// Merges previously stripped key names without retaining any secret values.
    pub fn merge_stripped_keys(&mut self, keys: impl IntoIterator<Item = String>) {
        self.stripped_keys.extend(keys);
    }

    /// Removes a specific key if present and not a protected invariant.
    pub fn remove(&mut self, key: &OsStr) -> Option<OsString> {
        if is_protected_invariant_key(key) {
            return None;
        }
        self.vars.remove(key)
    }

    /// Returns the sanitized key/value map ready to apply after `env_clear()`.
    pub fn vars(&self) -> &BTreeMap<OsString, OsString> {
        &self.vars
    }

    /// Returns the sorted set of variable names stripped during sanitization.
    /// Secret values are never retained or returned.
    pub fn stripped_keys(&self) -> &BTreeSet<String> {
        &self.stripped_keys
    }

    /// Returns `true` if `key` is present in the sanitized environment.
    pub fn contains_key(&self, key: &OsStr) -> bool {
        self.vars.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_exact_and_prefixed_sensitive_keys() {
        let env = SanitizedEnv::from_pairs([
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/home/alice"),
            ("GH_TOKEN", "ghp_secret"),
            ("GH_ENTERPRISE_TOKEN", "ghe_token"),
            ("GH_CONFIG_DIR", "/home/alice/.config/gh"),
            ("GITHUB_TOKEN", "ghs_secret"),
            ("GITHUB_ENTERPRISE_TOKEN", "ghe_secret"),
            ("SSH_AUTH_SOCK", "/tmp/ssh-agent.sock"),
            ("SSH_AGENT_PID", "1234"),
            ("GPG_AGENT_INFO", "/run/user/1000/gnupg"),
            ("GNUPGHOME", "/home/alice/.gnupg"),
            ("GIT_ASKPASS", "/bin/askpass"),
            ("SSH_ASKPASS", "/bin/ssh-askpass"),
            ("GIT_CONFIG", "/home/alice/.gitconfig"),
            ("GIT_CONFIG_PARAMETERS", "'sendemail.smtpServer=evil'"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_GLOBAL", "/home/alice/.gitconfig"),
            ("GIT_CONFIG_SYSTEM", "/etc/gitconfig"),
            ("GIT_CONFIG_KEY_0", "sendemail.smtpServer"),
            ("GIT_CONFIG_VALUE_0", "smtp.example.com"),
            ("GIT_SSH", "/usr/bin/ssh"),
            ("GIT_SSH_COMMAND", "ssh -i /tmp/key"),
            ("NETRC", "/home/alice/.netrc"),
            ("AWS_ACCESS_KEY_ID", "AKIAFAKE"),
            ("AWS_SECRET_ACCESS_KEY", "awssecret"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            ("SMTP_HOST", "smtp.example.com"),
            ("SMTP_PASS", "hunter2"),
            ("SMTPS_PASSWORD", "smtps-secret"),
            ("GIT_SEND_EMAIL_PASSWORD", "send-email-secret"),
            ("GIT_SEND_EMAIL_SMTP_USER", "smtp-user"),
            ("GIT_SMTP_PASS", "git-smtp-secret"),
            ("GIT_SMTP_SERVER", "smtp.git.example"),
            ("git_smtp_user", "git-smtp-lower"),
            ("MSMTP_PASSWORD", "msmtp-secret"),
            ("msmtp_account", "work"),
            ("SENDEMAIL_SMTPPASS", "sendemail-secret"),
            ("sendemail_identity", "dev"),
            ("MAIL_FROM", "alice@example.com"),
            ("SENDMAIL_PATH", "/usr/sbin/sendmail"),
            ("CORANTO_SESSION_SECRET", "session-secret"),
            ("CORANTO_BOOTSTRAP_SECRET", "bootsecret"),
            ("CORANTO_BOOTSTRAP_SECRET_FILE", "/run/coranto/secret"),
            ("CORANTO_CUSTOM_TOKEN", "custom-token"),
            ("CORANTO_CUSTOM_SECRET", "custom-secret"),
            ("SUDO_ASKPASS", "/bin/sudo-askpass"),
            ("CUSTOM_ASKPASS", "/bin/custom-askpass"),
            ("my_askpass", "/bin/lower-askpass"),
            ("GIT_CONFIG_NOSYSTEM", "0"),
            ("smtp_user", "alice"),
            ("gh_token", "lower_secret"),
        ]);

        assert!(env.contains_key(OsStr::new("PATH")));
        assert!(env.contains_key(OsStr::new("HOME")));
        assert_eq!(
            env.vars().get(OsStr::new("GIT_CONFIG_NOSYSTEM")),
            Some(&OsString::from("1"))
        );

        for key in [
            "GH_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GH_CONFIG_DIR",
            "GITHUB_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "SSH_AUTH_SOCK",
            "SSH_AGENT_PID",
            "GPG_AGENT_INFO",
            "GNUPGHOME",
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_KEY_0",
            "GIT_CONFIG_VALUE_0",
            "GIT_SSH",
            "GIT_SSH_COMMAND",
            "NETRC",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "SMTP_HOST",
            "SMTP_PASS",
            "SMTPS_PASSWORD",
            "GIT_SEND_EMAIL_PASSWORD",
            "GIT_SEND_EMAIL_SMTP_USER",
            "GIT_SMTP_PASS",
            "GIT_SMTP_SERVER",
            "git_smtp_user",
            "MSMTP_PASSWORD",
            "msmtp_account",
            "SENDEMAIL_SMTPPASS",
            "sendemail_identity",
            "MAIL_FROM",
            "SENDMAIL_PATH",
            "CORANTO_SESSION_SECRET",
            "CORANTO_BOOTSTRAP_SECRET",
            "CORANTO_BOOTSTRAP_SECRET_FILE",
            "CORANTO_CUSTOM_TOKEN",
            "CORANTO_CUSTOM_SECRET",
            "SUDO_ASKPASS",
            "CUSTOM_ASKPASS",
            "my_askpass",
            "smtp_user",
            "gh_token",
        ] {
            assert!(!env.contains_key(OsStr::new(key)), "{key} must be stripped");
            assert!(
                env.stripped_keys().contains(key),
                "{key} must be recorded in stripped_keys"
            );
        }
    }

    #[test]
    fn insert_refuses_sensitive_keys() {
        let mut env = SanitizedEnv::from_pairs([("PATH", "/usr/bin")]);
        assert!(!env.insert("GH_TOKEN", "nope"));
        assert!(!env.insert("GH_ENTERPRISE_TOKEN", "nope"));
        assert!(!env.insert("SMTP_PASSWORD", "nope"));
        assert!(!env.insert("SMTPS_USER", "nope"));
        assert!(!env.insert("GIT_SEND_EMAIL_PASSWORD", "nope"));
        assert!(!env.insert("GIT_SMTP_PASS", "nope"));
        assert!(!env.insert("MSMTP_PASS", "nope"));
        assert!(!env.insert("SENDEMAIL_SMTPPASS", "nope"));
        assert!(!env.insert("CORANTO_SESSION_SECRET", "nope"));
        assert!(!env.insert("CUSTOM_ASKPASS", "nope"));
        assert!(!env.insert("AWS_SESSION_TOKEN", "nope"));
        assert!(!env.insert("GIT_CONFIG_KEY_9", "credential.helper"));
        assert!(!env.insert("GIT_CONFIG_NOSYSTEM", "0"));
        assert!(env.remove(OsStr::new("GIT_CONFIG_NOSYSTEM")).is_none());
        assert_eq!(
            env.vars().get(OsStr::new("GIT_CONFIG_NOSYSTEM")),
            Some(&OsString::from("1"))
        );
        assert!(!env.contains_key(OsStr::new("GH_TOKEN")));
        assert!(!env.contains_key(OsStr::new("SMTP_PASSWORD")));
        assert!(!env.contains_key(OsStr::new("GIT_CONFIG_KEY_9")));
        assert!(env.insert("RUST_LOG", "info"));
        assert!(env.contains_key(OsStr::new("RUST_LOG")));
    }
}
