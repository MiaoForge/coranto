use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coranto_core::SessionInfo;
use subtle::ConstantTimeEq;
use tokio::time::Instant;

use crate::error::DaemonError;

/// Name of the `HttpOnly; SameSite=Strict` cookie carrying the opaque session ID.
pub const SESSION_COOKIE_NAME: &str = "coranto_session";

/// Name of the paired CSRF header required on state-changing/confirm endpoints.
pub const CSRF_HEADER_NAME: &str = "x-coranto-csrf";

const RANDOM_TOKEN_BYTES: usize = 32;

/// Stored server-side session record bound to an opaque cookie value.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub csrf_token: String,
    pub expires_at_unix_secs: u64,
    /// Monotonic expiry instant used for exact TTL enforcement (including WS timers).
    pub expires_at: Instant,
}

/// In-memory session store for authenticated local browser/client sessions.
#[derive(Debug, Clone, Default)]
pub struct SessionStore {
    inner: Arc<RwLock<HashMap<String, SessionRecord>>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates and stores a new session with independent CSPRNG session ID and CSRF token.
    pub fn create(&self, ttl: Duration) -> Result<(String, SessionInfo), DaemonError> {
        let session_id = generate_random_hex_token()?;
        let csrf_token = generate_random_hex_token()?;
        let now_instant = Instant::now();
        let expires_at = now_instant + ttl;
        let expires_at_unix_secs = unix_secs_now().saturating_add(ttl.as_secs());

        let record = SessionRecord {
            csrf_token: csrf_token.clone(),
            expires_at_unix_secs,
            expires_at,
        };

        let mut map = self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|_, existing| existing.expires_at > now_instant);
        map.insert(session_id.clone(), record);

        Ok((
            session_id,
            SessionInfo {
                csrf_token,
                expires_at_unix_secs,
            },
        ))
    }

    /// Looks up a non-expired session by opaque session ID.
    pub fn get(&self, session_id: &str) -> Option<SessionRecord> {
        let now = Instant::now();
        let map = self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let record = map.get(session_id)?;
        if record.expires_at <= now {
            return None;
        }
        Some(record.clone())
    }

    /// Verifies that `session_id` exists, is unexpired, and matches `csrf_token`
    /// in constant time.
    pub fn verify_csrf(&self, session_id: &str, csrf_token: &str) -> bool {
        let Some(record) = self.get(session_id) else {
            return false;
        };
        constant_time_eq(record.csrf_token.as_bytes(), csrf_token.as_bytes())
    }
}

/// Generates a 256-bit CSPRNG secret encoded as lowercase hexadecimal.
pub fn generate_random_hex_token() -> Result<String, DaemonError> {
    let mut bytes = [0u8; RANDOM_TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| DaemonError::Rng(err.to_string()))?;
    Ok(hex::encode(bytes))
}

/// Compares two byte slices in constant time.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

/// Returns the current Unix timestamp in whole seconds.
pub fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Formats the `Set-Cookie` header value for a newly issued local session.
///
/// Invariants:
/// - `HttpOnly`: prevents client JavaScript from reading the opaque session ID.
/// - `SameSite=Strict`: prevents cross-site navigation/requests from attaching the cookie.
/// - No `Secure` attribute: local loopback connections (`http://127.0.0.1` / `http://localhost`
///   including SSH port forwards) use plain HTTP.
/// - Because browsers do not isolate cookies by port on the same host, every request
///   with an `Origin` header must match the request `Host` (host + effective port)
///   unless explicitly listed in `--trusted-origin`.
/// - State-changing and confirmation endpoints additionally require the paired
///   `X-Coranto-Csrf` header.
pub fn format_session_cookie(session_id: &str) -> String {
    format!("{SESSION_COOKIE_NAME}={session_id}; HttpOnly; SameSite=Strict; Path=/")
}
