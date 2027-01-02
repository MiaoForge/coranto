use std::collections::HashSet;
use std::net::IpAddr;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::SESSION_COOKIE_NAME;

/// Authenticated session ID attached by router-level auth middleware.
#[derive(Debug, Clone)]
pub struct AuthenticatedSession(pub String);

/// Router-level authentication and CSRF middleware for protected `/api/v1` routes.
///
/// - `GET` and `HEAD` require a valid `coranto_session` cookie (`401`).
/// - All other HTTP methods (`POST`, `PUT`, `PATCH`, `DELETE`, etc.) require a
///   same-origin `Origin` header (`403`), a valid `coranto_session` cookie (`401`),
///   and a matching `X-Coranto-Csrf` header (`403`).
pub async fn session_or_mutation_auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let result = match *req.method() {
        Method::GET | Method::HEAD => require_session(&state, req.headers()),
        _ => require_mutation_auth(&state, req.headers()),
    };
    let session_id = match result {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    req.extensions_mut()
        .insert(AuthenticatedSession(session_id));
    next.run(req).await
}

/// Router-level authentication middleware for WebSocket upgrade endpoints.
///
/// Browsers cannot send custom CSRF headers on `new WebSocket(...)`, so WebSocket
/// upgrades require a valid same-origin `Origin` header (`403`) first, followed by
/// a valid `coranto_session` cookie (`401`).
pub async fn ws_auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    if let Err(err) = validate_required_origin(req.headers(), &state.http.trusted_origins) {
        return err.into_response();
    }
    let session_id = match require_session(&state, req.headers()) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    req.extensions_mut()
        .insert(AuthenticatedSession(session_id));
    next.run(req).await
}

/// Normalized `(scheme, lowercase_host, effective_port)` representation used for
/// strict same-origin comparison and explicit trusted-origin allowlisting.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NormalizedOrigin {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
}

/// Parses an explicitly configured trusted origin (e.g. `http://localhost:5173`,
/// `tauri://localhost`, `http://tauri.localhost`).
pub fn parse_trusted_origin(raw: &str) -> Option<NormalizedOrigin> {
    let origin = parse_origin(raw)?;
    match origin.scheme.as_str() {
        "http" | "https" | "tauri" => Some(origin),
        _ => None,
    }
}

/// Global middleware enforcing Host validation and optional strict Origin validation.
///
/// Cookie port-isolation invariant:
/// Browsers do not scope cookies by port, so `SameSite=Strict` alone cannot prevent
/// another web app on `http://localhost:<other-port>` from sending `coranto_session`.
/// By default we require any `Origin` header's host and effective port to match the
/// request `Host` header exactly (which naturally supports direct access such as
/// `127.0.0.1:3737` and SSH local port forwards such as `localhost:13737`).
/// Cross-port dev proxies that rewrite `Host` or Tauri desktop shell origins must be
/// explicitly opted into via `--trusted-origin` / `CORANTO_TRUSTED_ORIGINS`.
pub async fn host_origin_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if let Err(err) = validate_host_header(req.headers(), state.http.allowed_bind_ip) {
        return err.into_response();
    }
    if req.headers().contains_key(header::ORIGIN) {
        if let Err(err) = validate_required_origin(req.headers(), &state.http.trusted_origins) {
            return err.into_response();
        }
    }
    next.run(req).await
}

/// Validates that the request carries exactly one allowed `Host` header.
pub fn validate_host_header(
    headers: &HeaderMap,
    allowed_bind_ip: Option<IpAddr>,
) -> Result<(), HttpError> {
    let host = extract_single_header(headers, header::HOST)
        .ok_or_else(|| HttpError::forbidden("invalid_host", "missing or invalid Host header"))?;
    if !is_allowed_host(host, allowed_bind_ip) {
        return Err(HttpError::forbidden(
            "invalid_host",
            format!("Host `{host}` is not allowed"),
        ));
    }
    Ok(())
}

/// Validates that the request carries exactly one `Origin` header that either:
/// 1. Matches the request `Host` (scheme `http`, identical lowercase host and effective port), or
/// 2. Matches an explicitly configured entry in `trusted_origins`.
///
/// Required for WebSocket upgrades, session bootstrap, and sensitive/write endpoints.
pub fn validate_required_origin(
    headers: &HeaderMap,
    trusted_origins: &HashSet<NormalizedOrigin>,
) -> Result<(), HttpError> {
    if !headers.contains_key(header::ORIGIN) {
        return Err(HttpError::forbidden(
            "origin_required",
            "Origin header is required for this endpoint",
        ));
    }
    let origin_raw = extract_single_header(headers, header::ORIGIN)
        .ok_or_else(|| HttpError::forbidden("invalid_origin", "invalid or duplicate Origin"))?;
    let Some(origin) = parse_origin(origin_raw) else {
        return Err(HttpError::forbidden(
            "invalid_origin",
            format!("Origin `{origin_raw}` is not allowed"),
        ));
    };

    if trusted_origins.contains(&origin) {
        return Ok(());
    }

    let host_raw = extract_single_header(headers, header::HOST)
        .ok_or_else(|| HttpError::forbidden("invalid_host", "missing or invalid Host header"))?;
    if is_same_origin_as_http_host(&origin, host_raw) {
        return Ok(());
    }

    Err(HttpError::forbidden(
        "invalid_origin",
        format!("Origin `{origin_raw}` does not match Host `{host_raw}`"),
    ))
}

/// Extracts the opaque `coranto_session` cookie value if present and non-empty.
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some(cookie_val) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
                if !cookie_val.is_empty() {
                    return Some(cookie_val.to_owned());
                }
            }
        }
    }
    None
}

/// Checks whether a `Host` header value matches loopback hosts (`127.0.0.1`, `localhost`,
/// `[::1]`) or the configured bind IP (such as `127.0.0.2` or an explicitly opted-in
/// concrete non-loopback interface IP), with optional valid port.
pub fn is_allowed_host(host: &str, allowed_bind_ip: Option<IpAddr>) -> bool {
    let Some((hostname, _port)) = parse_authority(host) else {
        return false;
    };
    if hostname.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Ok(ip) = hostname.parse::<IpAddr>() else {
        return false;
    };
    match ip {
        IpAddr::V4(v4) if v4 == std::net::Ipv4Addr::LOCALHOST => true,
        IpAddr::V6(v6) if v6 == std::net::Ipv6Addr::LOCALHOST => true,
        other => allowed_bind_ip == Some(other),
    }
}

/// Checks whether `origin` matches the HTTP `Host` header (exact lowercase host
/// and effective port, defaulting to port `80` when omitted).
pub fn is_same_origin_as_http_host(origin: &NormalizedOrigin, host_header: &str) -> bool {
    if origin.scheme != "http" {
        return false;
    }
    let Some((host, port)) = parse_authority(host_header) else {
        return false;
    };
    let effective_host_port = port.or(Some(80));
    origin.host == host.to_ascii_lowercase() && origin.port == effective_host_port
}

fn parse_origin(raw: &str) -> Option<NormalizedOrigin> {
    if raw.is_empty() || raw.eq_ignore_ascii_case("null") {
        return None;
    }
    let (scheme_raw, authority) = raw.split_once("://")?;
    let scheme = scheme_raw.to_ascii_lowercase();
    let (host_raw, port_raw) = parse_authority(authority)?;
    let port = match scheme.as_str() {
        "http" => port_raw.or(Some(80)),
        "https" => port_raw.or(Some(443)),
        "tauri" => port_raw,
        _ => return None,
    };
    Some(NormalizedOrigin {
        scheme,
        host: host_raw.to_ascii_lowercase(),
        port,
    })
}

fn contains_forbidden_authority_chars(s: &str) -> bool {
    s.bytes().any(|b| {
        b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'@')
    })
}

/// Extracts `(hostname_without_brackets, optional_port)` while validating syntax.
fn parse_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty() || contains_forbidden_authority_chars(authority) {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (addr, after_bracket) = rest.split_once(']')?;
        if addr.is_empty() || addr.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        if after_bracket.is_empty() {
            return Some((addr, None));
        }
        let port = validate_port(after_bracket.strip_prefix(':')?)?;
        return Some((addr, Some(port)));
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        // Reject bare unbracketed IPv6 literals or extra colons.
        if host.contains(':') || host.is_empty() {
            return None;
        }
        let port = validate_port(port_str)?;
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn validate_port(port: &str) -> Option<u16> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u16 = port.parse().ok()?;
    if parsed == 0 {
        return None;
    }
    Some(parsed)
}

pub fn extract_single_header(
    headers: &HeaderMap,
    name: axum::http::header::HeaderName,
) -> Option<&str> {
    let mut iter = headers.get_all(name).iter();
    let first = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    first.to_str().ok()
}
