use coranto_core::AuditEventKind;
use coranto_db::store::append_audit_log_tx;
use coranto_db::{Database, NewAuditLogEntry};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{Sqlite, Transaction};

use crate::error::{GuardrailError, GuardrailViolation};
use crate::permission::{PermissionDecision, PermissionPolicyEngine, PermissionRequest};

const REDACTED: &str = "[REDACTED]";

/// Attribution actor written into `audit_log.actor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuditActor {
    Agent { provider: String },
    Human,
    Daemon,
}

impl AuditActor {
    pub fn as_actor_string(&self) -> String {
        match self {
            Self::Agent { provider } => {
                let clean = provider.trim();
                if clean.is_empty() {
                    "agent:unknown".to_owned()
                } else {
                    format!("agent:{clean}")
                }
            }
            Self::Human => "human".to_owned(),
            Self::Daemon => "daemon".to_owned(),
        }
    }
}

/// Gate 4 — Append-only audit log recorder reusing `0001` `audit_log` via
/// `coranto_db::store::append_audit_log_tx`, with automatic secret redaction.
#[derive(Debug, Default, Clone, Copy)]
pub struct AuditRecorder;

impl AuditRecorder {
    pub const fn new() -> Self {
        Self
    }

    /// Evaluates a Gate 1 permission request and records an immutable
    /// `permission_denied` row in `audit_log` if rejected.
    pub async fn check_permission_with_audit(
        &self,
        db: &Database,
        engine: &PermissionPolicyEngine,
        request: &PermissionRequest,
        actor: &AuditActor,
        item_id: Option<&str>,
        created_at: i64,
    ) -> Result<PermissionDecision, GuardrailError> {
        let decision = engine.evaluate(request);
        if let PermissionDecision::Deny { violation } = &decision {
            self.record_permission_denial(
                db,
                created_at,
                actor,
                item_id,
                violation,
                request.summary(),
            )
            .await?;
        }
        Ok(decision)
    }

    pub async fn record_permission_denial(
        &self,
        db: &Database,
        created_at: i64,
        actor: &AuditActor,
        item_id: Option<&str>,
        violation: &GuardrailViolation,
        request_summary: Value,
    ) -> Result<i64, GuardrailError> {
        let payload = serde_json::json!({
            "violation": violation,
            "request": request_summary,
        });
        self.record_event(
            db,
            created_at,
            actor,
            AuditEventKind::PermissionDenied,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_trailer_rejection(
        &self,
        db: &Database,
        created_at: i64,
        actor: &AuditActor,
        item_id: Option<&str>,
        violations: &[GuardrailViolation],
        context: Value,
    ) -> Result<i64, GuardrailError> {
        let payload = serde_json::json!({
            "violations": violations,
            "context": context,
        });
        self.record_event(
            db,
            created_at,
            actor,
            AuditEventKind::TrailerRejected,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_ai_suggestion(
        &self,
        db: &Database,
        created_at: i64,
        provider: impl Into<String>,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        self.record_event(
            db,
            created_at,
            &AuditActor::Agent {
                provider: provider.into(),
            },
            AuditEventKind::AiSuggestion,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_human_adoption(
        &self,
        db: &Database,
        created_at: i64,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        self.record_event(
            db,
            created_at,
            &AuditActor::Human,
            AuditEventKind::HumanAdoption,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_human_return(
        &self,
        db: &Database,
        created_at: i64,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        self.record_event(
            db,
            created_at,
            &AuditActor::Human,
            AuditEventKind::HumanReturn,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_human_edit(
        &self,
        db: &Database,
        created_at: i64,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        self.record_event(
            db,
            created_at,
            &AuditActor::Human,
            AuditEventKind::HumanDraftEdit,
            item_id,
            payload,
        )
        .await
    }

    pub async fn record_dry_run_snapshot(
        &self,
        db: &Database,
        created_at: i64,
        actor: &AuditActor,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        self.record_event(
            db,
            created_at,
            actor,
            AuditEventKind::DryRunSnapshot,
            item_id,
            payload,
        )
        .await
    }

    /// Persists an immutable audit event in its own transaction after redacting secrets.
    pub async fn record_event(
        &self,
        db: &Database,
        created_at: i64,
        actor: &AuditActor,
        event_type: AuditEventKind,
        item_id: Option<&str>,
        payload: Value,
    ) -> Result<i64, GuardrailError> {
        let mut tx = db.begin_immediate().await?;
        let id = self
            .record_event_tx(&mut tx, created_at, actor, event_type, item_id, payload)
            .await?;
        tx.commit().await.map_err(coranto_db::DbError::Sqlx)?;
        Ok(id)
    }

    /// Persists an immutable audit event inside an existing SQLite transaction
    /// after redacting sensitive fields and inline token patterns.
    pub async fn record_event_tx(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        created_at: i64,
        actor: &AuditActor,
        event_type: AuditEventKind,
        item_id: Option<&str>,
        mut payload: Value,
    ) -> Result<i64, GuardrailError> {
        redact_json_secrets(&mut payload);
        let payload_json = serde_json::to_string(&payload)?;
        let id = append_audit_log_tx(
            tx,
            &NewAuditLogEntry {
                created_at,
                actor: actor.as_actor_string(),
                event_type,
                item_id: item_id.map(str::to_owned),
                payload_json,
            },
        )
        .await?;
        Ok(id)
    }
}

/// Recursively scrubs sensitive JSON keys, cross-element `argv` flag values,
/// and inline credential patterns so secrets never enter the immutable `audit_log`.
pub fn redact_json_secrets(value: &mut Value) {
    match value {
        Value::Object(map) => redact_map(map),
        Value::Array(items) => {
            redact_argv_elements(items);
            for item in items {
                redact_json_secrets(item);
            }
        }
        Value::String(text) => {
            *text = redact_string_secrets(text);
        }
        _ => {}
    }
}

/// Redacts sensitive values appearing in the element immediately following a
/// flag or config option inside string arrays such as `request.argv`.
fn redact_argv_elements(items: &mut [Value]) {
    const SENSITIVE_VALUE_FLAGS: &[&str] = &[
        "--smtp-pass",
        "--smtp-password",
        "--password",
        "--passwd",
        "--pass",
        "--token",
        "--access-token",
        "--auth-token",
        "--api-key",
        "--apikey",
        "--secret",
        "--client-secret",
        "--private-key",
        "--passphrase",
        "--gpg-passphrase",
        "--authorization",
        "--auth",
        "--csrf",
        "--cookie",
    ];
    let mut i = 0usize;
    while i + 1 < items.len() {
        let flag_lower = match &items[i] {
            Value::String(s) => s.to_ascii_lowercase(),
            _ => {
                i += 1;
                continue;
            }
        };
        if SENSITIVE_VALUE_FLAGS.contains(&flag_lower.as_str()) {
            if matches!(items[i + 1], Value::String(_)) {
                items[i + 1] = Value::String(REDACTED.to_owned());
            }
            i += 2;
            continue;
        }
        if flag_lower == "-h" || flag_lower == "--header" {
            if let Value::String(hdr) = &mut items[i + 1] {
                if let Some((name, _)) = hdr.split_once(':') {
                    let hname = name.trim().to_ascii_lowercase();
                    if matches!(
                        hname.as_str(),
                        "authorization"
                            | "proxy-authorization"
                            | "cookie"
                            | "set-cookie"
                            | "x-api-key"
                            | "x-auth-token"
                            | "x-coranto-csrf"
                            | "token"
                    ) {
                        *hdr = format!("{name}: {REDACTED}");
                    }
                }
            }
            i += 2;
            continue;
        }
        if flag_lower == "-c" {
            if let Value::String(kv) = &mut items[i + 1] {
                if let Some((key, _)) = kv.split_once('=') {
                    let klower = key.trim().to_ascii_lowercase();
                    if klower.starts_with("credential.")
                        || klower.starts_with("gpg.")
                        || matches!(
                            klower.as_str(),
                            "sendemail.smtppass" | "sendemail.smtppassword" | "http.extraheader"
                        )
                        || klower.contains("pass")
                        || klower.contains("token")
                        || klower.contains("secret")
                    {
                        *kv = format!("{key}={REDACTED}");
                    }
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }
}

fn redact_map(map: &mut Map<String, Value>) {
    for (key, val) in map.iter_mut() {
        if is_sensitive_key(key) {
            *val = Value::String(REDACTED.to_owned());
        } else {
            redact_json_secrets(val);
        }
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase().replace('-', "_");
    if lower.ends_with("_sha256")
        || lower.ends_with("_hash")
        || lower.ends_with("_id")
        || lower.ends_with("_count")
        || lower.ends_with("_name")
        || lower.ends_with("_kind")
        || lower.ends_with("_len")
    {
        return false;
    }
    matches!(
        lower.as_str(),
        "gh_token"
            | "github_token"
            | "token"
            | "approval_token"
            | "auth_token"
            | "x_auth_token"
            | "password"
            | "passwd"
            | "passphrase"
            | "gpg_passphrase"
            | "secret"
            | "secret_key"
            | "client_secret"
            | "api_key"
            | "apikey"
            | "x_api_key"
            | "authorization"
            | "proxy_authorization"
            | "smtp_password"
            | "smtp_pass"
            | "ssh_auth_sock"
            | "gpg_agent_info"
            | "private_key"
            | "cookie"
            | "set_cookie"
            | "csrf"
            | "csrf_token"
            | "credential"
            | "credentials"
    ) || lower.ends_with("_token")
        || lower.ends_with("_secret")
        || lower.ends_with("_secret_key")
        || lower.ends_with("_password")
        || lower.ends_with("_pass")
        || lower.ends_with("_passphrase")
        || lower.ends_with("_api_key")
        || lower.ends_with("_private_key")
        || lower.ends_with("_csrf")
}

pub fn redact_string_secrets(input: &str) -> String {
    let mut out = redact_pem_blocks(input);
    out = redact_inline_header_secrets(&out);
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "sk-"] {
        out = redact_after_token_boundary_prefix(&out, prefix);
    }
    for scheme in ["bearer", "basic", "token"] {
        out = redact_auth_scheme(&out, scheme);
    }
    out = redact_inline_kv_secrets(&out);
    out = redact_cli_flag_secrets(&out);
    out = redact_url_userinfo(&out);
    out
}

/// Redacts sensitive HTTP header values embedded inside log lines or error
/// strings (for example `Authorization: ...` or `X-Coranto-Csrf: ...`).
fn redact_inline_header_secrets(input: &str) -> String {
    const HEADERS: &[&str] = &[
        "proxy-authorization:",
        "authorization:",
        "x-coranto-csrf:",
        "x-api-key:",
        "x-auth-token:",
        "set-cookie:",
        "cookie:",
    ];
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while !remaining.is_empty() {
        let lower = remaining.to_ascii_lowercase();
        let mut earliest: Option<(usize, &str)> = None;
        for hdr in HEADERS {
            let mut search_from = 0usize;
            while let Some(rel) = lower[search_from..].find(hdr) {
                let pos = search_from + rel;
                let prev_ok = if pos == 0 {
                    true
                } else {
                    remaining[..pos]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                };
                if prev_ok {
                    if earliest.is_none_or(|(best_pos, best_hdr)| {
                        pos < best_pos || (pos == best_pos && hdr.len() > best_hdr.len())
                    }) {
                        earliest = Some((pos, hdr));
                    }
                    break;
                }
                search_from = pos + hdr.len();
            }
        }
        let Some((pos, hdr)) = earliest else {
            break;
        };
        let after_colon_idx = pos + hdr.len();
        let after_colon = &remaining[after_colon_idx..];
        let ws_len = after_colon
            .bytes()
            .take_while(|b| matches!(*b, b' ' | b'\t'))
            .count();
        let val_start = &after_colon[ws_len..];
        let val_len = val_start
            .find(['\r', '\n', '"', '\''])
            .unwrap_or(val_start.len());
        let val_trimmed = val_start[..val_len].trim_end();
        result.push_str(&remaining[..after_colon_idx + ws_len]);
        if !val_trimmed.is_empty() {
            result.push_str(REDACTED);
            result.push_str(&val_start[val_trimmed.len()..val_len]);
        } else {
            result.push_str(&val_start[..val_len]);
        }
        remaining = &val_start[val_len..];
    }
    result.push_str(remaining);
    result
}

/// Redacts PEM-encoded private key blocks completely between BEGIN and END markers.
fn redact_pem_blocks(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(begin_pos) = remaining.find("-----BEGIN ") {
        let after_begin = &remaining[begin_pos..];
        let Some(header_end) = after_begin["-----BEGIN ".len()..]
            .find("-----")
            .map(|rel| "-----BEGIN ".len() + rel + 5)
        else {
            break;
        };
        let label = &after_begin["-----BEGIN ".len()..header_end - 5];
        if label.to_ascii_uppercase().contains("PRIVATE KEY") {
            result.push_str(&remaining[..begin_pos]);
            result.push_str(REDACTED);
            let end_marker = format!("-----END {label}-----");
            if let Some(end_rel) = after_begin[header_end..].find(&end_marker) {
                remaining = &after_begin[header_end + end_rel + end_marker.len()..];
            } else {
                // Unterminated private key block — redact the remainder defensively.
                return result;
            }
        } else {
            result.push_str(&remaining[..begin_pos + header_end]);
            remaining = &after_begin[header_end..];
        }
    }
    result.push_str(remaining);
    result
}

/// Redacts tokens after `prefix` only when `prefix` begins at a non-alphanumeric
/// boundary (preventing false positives such as `task-123` or `disk-info.c` for `sk-`).
fn redact_after_token_boundary_prefix(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(pos) = remaining.find(prefix) {
        let is_boundary = if pos == 0 {
            true
        } else {
            remaining[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
        };
        if !is_boundary {
            result.push_str(&remaining[..pos + prefix.len()]);
            remaining = &remaining[pos + prefix.len()..];
            continue;
        }
        result.push_str(&remaining[..pos + prefix.len()]);
        let after = &remaining[pos + prefix.len()..];
        let token_len = find_unquoted_secret_end(after, false);
        if token_len > 0 {
            result.push_str(REDACTED);
        }
        remaining = &after[token_len..];
    }
    result.push_str(remaining);
    result
}

/// Redacts case-insensitive HTTP auth header schemes (`Bearer`, `Basic`, `Token`)
/// followed by one or more horizontal whitespace characters.
fn redact_auth_scheme(input: &str, scheme: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    let scheme_len = scheme.len();
    while !remaining.is_empty() {
        let lower = remaining.to_ascii_lowercase();
        let Some(pos) = lower.find(scheme) else {
            break;
        };
        let prev_ok = if pos == 0 {
            true
        } else {
            remaining[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
        };
        let after_pos = pos + scheme_len;
        let after = &remaining[after_pos..];
        let ws_len = after
            .bytes()
            .take_while(|b| matches!(*b, b' ' | b'\t'))
            .count();

        if prev_ok && ws_len > 0 {
            let value_start = &after[ws_len..];
            // A Chinese compiler discussion can use "token" as a noun. HTTP
            // token credentials use ASCII. Still scan the rest for real secrets.
            if scheme == "token"
                && value_start.starts_with(|c: char| ('\u{4e00}'..='\u{9fff}').contains(&c))
                && remaining[..pos]
                    .chars()
                    .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
                && !remaining[..pos].trim_end().ends_with(':')
            {
                result.push_str(&remaining[..after_pos]);
                remaining = after;
                continue;
            }
            let token_len = find_unquoted_secret_end(value_start, false);
            if token_len > 0 {
                result.push_str(&remaining[..after_pos + ws_len]);
                result.push_str(REDACTED);
                remaining = &value_start[token_len..];
                continue;
            }
        }
        result.push_str(&remaining[..after_pos]);
        remaining = after;
    }
    result.push_str(remaining);
    result
}

/// Finds the end byte offset of an unquoted secret value without splitting
/// the closing bracket of an already-emitted `[REDACTED]` marker.
fn find_unquoted_secret_end(body: &str, stop_on_shell_ops: bool) -> usize {
    body.char_indices()
        .find_map(|(idx, ch)| {
            let delimiter = ch.is_whitespace()
                || matches!(ch, ',' | ';' | ')')
                || (!stop_on_shell_ops && matches!(ch, '"' | '\''))
                || (stop_on_shell_ops && matches!(ch, '&' | '|'))
                || (ch == ']' && !body[..=idx].ends_with(REDACTED));
            delimiter.then_some(idx)
        })
        .unwrap_or(body.len())
}

/// Redacts inline `KEY=VALUE` credential assignments embedded inside logs or command strings.
fn redact_inline_kv_secrets(input: &str) -> String {
    const KV_KEYS: &[&str] = &[
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "SMTP_PASSWORD",
        "SMTP_PASS",
        "API_KEY",
        "AUTH_TOKEN",
        "APPROVAL_TOKEN",
        "CLIENT_SECRET",
        "SECRET_KEY",
        "PASSPHRASE",
        "GPG_PASSPHRASE",
        "X_CORANTO_CSRF",
        "CSRF_TOKEN",
        "PASSWORD",
        "TOKEN",
        "SECRET",
    ];
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while !remaining.is_empty() {
        let Some(eq_pos) = remaining.find('=') else {
            break;
        };
        let before = &remaining[..eq_pos];
        let key_start = before
            .char_indices()
            .rfind(|&(_, ch)| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
            .map_or(0, |(idx, ch)| idx + ch.len_utf8());
        let key = &before[key_start..];
        let normalized = key.to_ascii_uppercase().replace('-', "_");
        // Skip CLI flags here (handled by `redact_cli_flag_secrets` with `--` boundary).
        let is_cli_flag = key.starts_with('-');
        if !is_cli_flag && KV_KEYS.contains(&normalized.as_str()) {
            let after_eq = &remaining[eq_pos + 1..];
            let (quote_prefix, val_body) = if let Some(rest) = after_eq.strip_prefix('"') {
                ("\"", rest)
            } else if let Some(rest) = after_eq.strip_prefix('\'') {
                ("'", rest)
            } else {
                ("", after_eq)
            };
            let val_len = if !quote_prefix.is_empty() {
                val_body.find(quote_prefix).unwrap_or(val_body.len())
            } else {
                // Earlier passes may have replaced a token suffix. Its
                // closing bracket belongs to the marker, not the surrounding text.
                find_unquoted_secret_end(val_body, true)
            };
            result.push_str(&remaining[..eq_pos + 1]);
            result.push_str(quote_prefix);
            if val_len > 0 {
                result.push_str(REDACTED);
            }
            let rest = &val_body[val_len..];
            if !quote_prefix.is_empty() {
                if let Some(after_q) = rest.strip_prefix(quote_prefix) {
                    result.push_str(quote_prefix);
                    remaining = after_q;
                } else {
                    remaining = rest;
                }
            } else {
                remaining = rest;
            }
        } else {
            result.push_str(&remaining[..eq_pos + 1]);
            remaining = &remaining[eq_pos + 1..];
        }
    }
    result.push_str(remaining);
    result
}

/// Redacts sensitive CLI flag values in both `--flag=VALUE` and `--flag VALUE` forms.
fn redact_cli_flag_secrets(input: &str) -> String {
    const FLAGS: &[&str] = &[
        "--smtp-password",
        "--smtp-pass",
        "--password",
        "--passphrase",
        "--client-secret",
        "--auth-token",
        "--api-key",
        "--token",
        "--secret",
    ];
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while !remaining.is_empty() {
        let lower = remaining.to_ascii_lowercase();
        let mut earliest: Option<(usize, &str)> = None;
        for flag in FLAGS {
            if let Some(pos) = lower.find(flag) {
                let prev_ok = if pos == 0 {
                    true
                } else {
                    remaining[..pos]
                        .chars()
                        .next_back()
                        .is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ';'))
                };
                if prev_ok
                    && earliest.is_none_or(|(best_pos, best_flag)| {
                        pos < best_pos || (pos == best_pos && flag.len() > best_flag.len())
                    })
                {
                    earliest = Some((pos, flag));
                }
            }
        }
        let Some((pos, flag)) = earliest else {
            break;
        };
        let after_flag_idx = pos + flag.len();
        let after_flag = &remaining[after_flag_idx..];
        if let Some(after_eq) = after_flag.strip_prefix('=') {
            result.push_str(&remaining[..after_flag_idx + 1]);
            let (q, body) = if let Some(r) = after_eq.strip_prefix('"') {
                ("\"", r)
            } else if let Some(r) = after_eq.strip_prefix('\'') {
                ("'", r)
            } else {
                ("", after_eq)
            };
            let val_len = if !q.is_empty() {
                body.find(q).unwrap_or(body.len())
            } else {
                find_unquoted_secret_end(body, false)
            };
            result.push_str(q);
            if val_len > 0 {
                result.push_str(REDACTED);
            }
            let rest = &body[val_len..];
            if !q.is_empty() {
                if let Some(after_q) = rest.strip_prefix(q) {
                    result.push_str(q);
                    remaining = after_q;
                } else {
                    remaining = rest;
                }
            } else {
                remaining = rest;
            }
        } else {
            let ws_len = after_flag
                .bytes()
                .take_while(|b| matches!(*b, b' ' | b'\t'))
                .count();
            if ws_len > 0 {
                let val_start = &after_flag[ws_len..];
                let (q, body) = if let Some(r) = val_start.strip_prefix('"') {
                    ("\"", r)
                } else if let Some(r) = val_start.strip_prefix('\'') {
                    ("'", r)
                } else {
                    ("", val_start)
                };
                let val_len = if !q.is_empty() {
                    body.find(q).unwrap_or(body.len())
                } else {
                    find_unquoted_secret_end(body, false)
                };
                result.push_str(&remaining[..after_flag_idx + ws_len]);
                result.push_str(q);
                if val_len > 0 {
                    result.push_str(REDACTED);
                }
                let rest = &body[val_len..];
                if !q.is_empty() {
                    if let Some(after_q) = rest.strip_prefix(q) {
                        result.push_str(q);
                        remaining = after_q;
                    } else {
                        remaining = rest;
                    }
                } else {
                    remaining = rest;
                }
            } else {
                result.push_str(&remaining[..after_flag_idx]);
                remaining = after_flag;
            }
        }
    }
    result.push_str(remaining);
    result
}

/// Redacts URL userinfo credentials both with (`user:pass@host`) and without
/// (`raw_oauth_token@host`) a colon.
fn redact_url_userinfo(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(scheme_end) = remaining.find("://") {
        let after_scheme_pos = scheme_end + 3;
        result.push_str(&remaining[..after_scheme_pos]);
        let after_scheme = &remaining[after_scheme_pos..];
        let authority_end = after_scheme
            .find(['/', '?', '#', ' ', '\t', '\n', '"', '\''])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            result.push_str(REDACTED);
            result.push('@');
            result.push_str(&authority[at_pos + 1..]);
        } else {
            result.push_str(authority);
        }
        remaining = &after_scheme[authority_end..];
    }
    result.push_str(remaining);
    result
}
