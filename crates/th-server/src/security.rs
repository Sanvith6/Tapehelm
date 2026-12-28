//! Per-launch 256-bit bearer token generation and strict localhost security guards.

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use thiserror::Error;

/// Errors raised during security token generation or server initialization.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ServerError {
    /// CSPRNG token generation failed.
    #[error("failed to generate session token: {0}")]
    Rng(String),
    /// Network bind or runtime error.
    #[error("server io error: {0}")]
    Io(String),
}

/// Generates a 32-byte (64 lowercase hex char) cryptographic random bearer token.
pub fn generate_session_token() -> Result<String, ServerError> {
    let mut buf = [0u8; 32];
    getrandom::getrandom(&mut buf).map_err(|e| ServerError::Rng(e.to_string()))?;
    let mut hex = String::with_capacity(64);
    for b in buf {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(hex)
}

/// Constant-time equality comparison for bearer tokens.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Returns `true` iff `host` targets loopback (`127.0.0.1[:port]`, `localhost[:port]`, `[::1][:port]`).
#[must_use]
pub fn is_localhost_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h == "127.0.0.1" || h == "localhost" || h == "[::1]" {
        return true;
    }
    if let Some(port) = h.strip_prefix("127.0.0.1:") {
        return is_valid_port(port);
    }
    if let Some(port) = h.strip_prefix("localhost:") {
        return is_valid_port(port);
    }
    if let Some(port) = h.strip_prefix("[::1]:") {
        return is_valid_port(port);
    }
    false
}

/// Returns `true` iff `origin` is `http://` or `https://` targeting a loopback host.
#[must_use]
pub fn is_localhost_origin(origin: &str) -> bool {
    let o = origin.trim().to_ascii_lowercase();
    if let Some(rest) = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")) {
        return is_localhost_host(rest);
    }
    false
}

/// Returns `true` iff `host` is a well-formed non-empty ASCII host (optionally with `:port`).
#[must_use]
pub fn is_valid_ascii_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 255 {
        return false;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\' && b != b'@')
    {
        return false;
    }
    if let Some(rest) = host.strip_prefix('[') {
        let Some((ip6, tail)) = rest.split_once(']') else {
            return false;
        };
        if ip6.is_empty() {
            return false;
        }
        return tail.is_empty() || tail.strip_prefix(':').is_some_and(is_valid_port);
    }
    if let Some((name, port)) = host.rsplit_once(':') {
        return !name.is_empty() && !name.contains(':') && is_valid_port(port);
    }
    true
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

/// Validates `Host` (required, fail-closed) and `Origin` (when present) against loopback rules.
pub fn check_host_and_origin(headers: &HeaderMap) -> Result<(), StatusCode> {
    check_daemon_host_and_origin(headers, false)
}

/// Validates `Host` (required, fail-closed) and `Origin` (when present).
///
/// When `allow_non_loopback_host` is `true` (used only by a headless daemon explicitly bound to a
/// non-loopback address), valid ASCII domain/IP `Host` headers are permitted while cross-site
/// browser `Origin` headers remain hard-rejected with `403`.
pub fn check_daemon_host_and_origin(
    headers: &HeaderMap,
    allow_non_loopback_host: bool,
) -> Result<(), StatusCode> {
    let host = headers
        .get(header::HOST)
        .ok_or(StatusCode::FORBIDDEN)?
        .to_str()
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let host_ok = if allow_non_loopback_host {
        is_valid_ascii_host(host)
    } else {
        is_localhost_host(host)
    };
    if !host_ok {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(origin_hdr) = headers.get(header::ORIGIN) {
        let origin = origin_hdr.to_str().map_err(|_| StatusCode::FORBIDDEN)?;
        if !is_localhost_origin(origin) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}

/// Extracts and validates the session token from `Authorization: Bearer <token>`,
/// `X-Tapehelm-Token: <token>`, or `?token=<token>`.
#[must_use]
pub fn is_authorized(headers: &HeaderMap, query: Option<&str>, expected_token: &str) -> bool {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(supplied) = auth.strip_prefix("Bearer ").map(str::trim) {
            if constant_time_eq(supplied.as_bytes(), expected_token.as_bytes()) {
                return true;
            }
        }
    }
    if let Some(xtok) = headers
        .get("x-tapehelm-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
    {
        if constant_time_eq(xtok.as_bytes(), expected_token.as_bytes()) {
            return true;
        }
    }
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some(val) = pair.strip_prefix("token=") {
                if constant_time_eq(val.as_bytes(), expected_token.as_bytes()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Applies strict local console security headers to an HTTP response header map.
pub fn apply_security_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; connect-src 'self' ws://127.0.0.1:* ws://localhost:*; style-src 'self' 'unsafe-inline'; script-src 'self';",
        ),
    );
}
