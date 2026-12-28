const TOKEN_PREFIXES: &[&str] = &["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];
const ENV_KEYS: &[&str] = &[
    "gh_token=",
    "github_token=",
    "gh_enterprise_token=",
    "github_enterprise_token=",
];

/// Redacts GitHub tokens, Bearer/Basic Authorization headers (`:` or `=`), and
/// case-insensitive env-style token assignments (including quoted values and
/// enterprise token variants) before diagnostics reach logs, HTTP responses,
/// SQLite `error_message`, or `audit_log`.
pub fn redact_secrets(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        let auth_colon = lower.find("authorization:").map(|i| (i, ':'));
        let auth_eq = lower.find("authorization=").map(|i| (i, '='));
        let auth_match = match (auth_colon, auth_eq) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some((idx, sep)) = auth_match {
            let has_nl = line.ends_with('\n');
            // Always redact any secrets appearing before the Authorization header/assignment.
            out.push_str(&redact_tokens_and_env(&line[..idx]));
            if sep == ':' {
                out.push_str("Authorization: [REDACTED]");
            } else {
                out.push_str("Authorization=[REDACTED]");
            }
            if has_nl {
                out.push('\n');
            }
            continue;
        }
        out.push_str(&redact_tokens_and_env(line));
    }
    out
}

fn redact_tokens_and_env(input: &str) -> String {
    let mut result = redact_env_assignments(input);
    for prefix in TOKEN_PREFIXES {
        let mut search_from = 0;
        while let Some(rel) = result[search_from..].find(prefix) {
            let start = search_from + rel;
            let after_prefix = start + prefix.len();
            let token_len = result[after_prefix..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if token_len >= 8 {
                let end = after_prefix + token_len;
                result.replace_range(start..end, "[REDACTED_TOKEN]");
                search_from = start + "[REDACTED_TOKEN]".len();
            } else {
                search_from = after_prefix;
            }
        }
    }
    result
}

fn redact_env_assignments(input: &str) -> String {
    let mut out = input.to_owned();
    let mut lower = out.to_ascii_lowercase();

    for key in ENV_KEYS {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(key) {
            let val_start = search_from + rel + key.len();
            let bytes = out.as_bytes();
            let Some(&first) = bytes.get(val_start) else {
                break;
            };
            let (val_end, replacement) = if first == b'"' {
                let mut i = val_start + 1;
                let mut escaped = false;
                while i < bytes.len() {
                    let b = bytes[i];
                    if escaped {
                        escaped = false;
                        i += 1;
                        continue;
                    }
                    if b == b'\\' {
                        escaped = true;
                        i += 1;
                        continue;
                    }
                    if b == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                (i, "\"[REDACTED]\"")
            } else if first == b'\'' {
                let mut i = val_start + 1;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'\'' {
                    i += 1;
                }
                (i, "'[REDACTED]'")
            } else {
                let len = out[val_start..]
                    .bytes()
                    .take_while(|b| {
                        !b.is_ascii_whitespace() && !matches!(b, b';' | b',' | b'"' | b'\'')
                    })
                    .count();
                (val_start + len, "[REDACTED]")
            };

            if val_end > val_start {
                out.replace_range(val_start..val_end, replacement);
                lower.replace_range(val_start..val_end, &replacement.to_ascii_lowercase());
                search_from = val_start + replacement.len();
            } else {
                search_from = val_start;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_github_tokens_auth_headers_and_env_vars() {
        let raw = "Authorization: Bearer ghp_1234567890abcdef1234\nGH_TOKEN=github_pat_ABCDEF1234567890 error\nplain message";
        let clean = redact_secrets(raw);
        assert!(!clean.contains("ghp_1234567890"));
        assert!(!clean.contains("github_pat_ABCDEF"));
        assert!(clean.contains("Authorization: [REDACTED]"));
        assert!(clean.contains("GH_TOKEN=[REDACTED]"));
        assert!(clean.contains("plain message"));
    }

    #[test]
    fn redacts_prefix_before_authorization_header() {
        let raw = "GH_TOKEN=ghp_prefixsecret123456 Authorization: Bearer other_secret_val\n";
        let clean = redact_secrets(raw);
        assert!(!clean.contains("ghp_prefixsecret123456"));
        assert!(!clean.contains("other_secret_val"));
        assert!(clean.contains("GH_TOKEN=[REDACTED]"));
        assert!(clean.contains("Authorization: [REDACTED]"));
    }

    #[test]
    fn redacts_quoted_mixed_case_enterprise_and_auth_eq_secrets() {
        let raw = "\
GH_TOKEN=\"opaque-double-quoted-secret\"\n\
Gh_Token='opaque-single-quoted-secret'\n\
GH_ENTERPRISE_TOKEN=\"ent-secret-123\"\n\
GITHUB_ENTERPRISE_TOKEN=ent-plain-456;\n\
Authorization=Bearer eq-bearer-secret-789\n\
gh_token=\"escaped \\\"quote\\\" secret\"\n";
        let clean = redact_secrets(raw);
        for leaked in [
            "opaque-double-quoted-secret",
            "opaque-single-quoted-secret",
            "ent-secret-123",
            "ent-plain-456",
            "eq-bearer-secret-789",
            "escaped \\\"quote\\\" secret",
        ] {
            assert!(
                !clean.contains(leaked),
                "leaked secret `{leaked}` in: {clean}"
            );
        }
        assert!(clean.contains("GH_TOKEN=\"[REDACTED]\""));
        assert!(clean.contains("Gh_Token='[REDACTED]'"));
        assert!(clean.contains("GH_ENTERPRISE_TOKEN=\"[REDACTED]\""));
        assert!(clean.contains("GITHUB_ENTERPRISE_TOKEN=[REDACTED];"));
        assert!(clean.contains("Authorization=[REDACTED]"));
    }
}
