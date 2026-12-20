//! Optional read-only authentication for the public HTTP/WebSocket server.
//!
//! When ``settings.api_token`` is empty (the default), every request passes
//! through with a single atomic pointer load and zero allocations. When set,
//! API and WebSocket endpoints require either:
//!
//! - ``Authorization: Bearer <token>``
//! - ``Authorization: Basic <base64(user:token)>`` (for Prometheus ``basic_auth``)
//! - ``Cookie: vigil_auth=<token>`` (set by ``POST /auth`` with ``HttpOnly`` and
//!   ``SameSite=Strict`` so browser dashboards never store tokens in URLs or
//!   ``localStorage``)
//!
//! Static dashboard files (``/``, ``/assets/*``) remain readable so browsers
//! can load the sign-in gate.

use std::sync::Arc;

use arc_swap::ArcSwap;
use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::http::json_response;

pub const COOKIE_NAME: &str = "vigil_auth";

/// Shared hot-reloadable public API token. Empty string disables public auth.
#[derive(Clone)]
pub struct PublicAuth {
    token: Arc<ArcSwap<String>>,
}

impl PublicAuth {
    pub fn new(token: Arc<ArcSwap<String>>) -> Self {
        Self { token }
    }

    pub fn current(&self) -> Arc<String> {
        self.token.load_full()
    }

    pub fn is_authorized(&self, headers: &HeaderMap, expected: &str) -> bool {
        if expected.is_empty() {
            return true;
        }
        if let Some(bearer) = extract_bearer(headers)
            && constant_time_eq(expected, bearer)
        {
            return true;
        }
        if let Some(basic) = extract_basic_password(headers)
            && constant_time_eq(expected, &basic)
        {
            return true;
        }
        cookie_matches(headers, COOKIE_NAME, expected)
    }
}

/// Constant-time string comparison preventing timing leaks on token guesses.
pub fn constant_time_eq(expected: &str, candidate: &str) -> bool {
    let (a, b) = (expected.as_bytes(), candidate.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let auth = header_str(headers, header::AUTHORIZATION)?;
    let prefix = auth.get(..7)?;
    if prefix.eq_ignore_ascii_case("Bearer ") {
        Some(&auth[7..])
    } else {
        None
    }
}

fn extract_basic_password(headers: &HeaderMap) -> Option<String> {
    let auth = header_str(headers, header::AUTHORIZATION)?;
    let prefix = auth.get(..6)?;
    if !prefix.eq_ignore_ascii_case("Basic ") {
        return None;
    }
    let decoded = STANDARD.decode(auth[6..].trim().as_bytes()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    Some(match text.split_once(':') {
        Some((_user, pass)) => pass.to_string(),
        None => text,
    })
}

/// Checks every ``Cookie`` header and every ``cookie_name=value`` entry so
/// HTTP/2 multi-header cookies or shadowed stale cookies cannot mask a valid
/// session token.
fn cookie_matches(headers: &HeaderMap, cookie_name: &str, expected: &str) -> bool {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|raw| raw.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name.trim() == cookie_name && constant_time_eq(expected, value.trim()))
}

/// True when a reverse proxy signals the browser reached Vigil over HTTPS,
/// allowing the ``Secure`` cookie attribute without breaking plain HTTP LANs.
fn is_forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|proto| proto.trim().eq_ignore_ascii_case("https"))
}

#[derive(Serialize)]
struct AuthError<'a> {
    error: &'a str,
}

fn unauthorized() -> Response {
    let mut res = json_response(&AuthError {
        error: "Authentication required.",
    });
    *res.status_mut() = StatusCode::UNAUTHORIZED;
    res.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"Vigil\""),
    );
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// Route-layer middleware attached directly to the public API and WebSocket
/// routes in ``server::router``. Static dashboard files and ``/auth*`` stay
/// outside this layer so browsers can load the sign-in gate.
pub async fn guard(State(auth): State<PublicAuth>, request: Request, next: Next) -> Response {
    if *request.method() == Method::OPTIONS {
        return next.run(request).await;
    }
    let expected = auth.current();
    if expected.is_empty() {
        return next.run(request).await;
    }
    if !auth.is_authorized(request.headers(), &expected) {
        return unauthorized();
    }
    next.run(request).await
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub token: String,
}

#[derive(Serialize)]
pub struct AuthStatusResponse {
    pub required: bool,
    pub authenticated: bool,
}

/// ``GET /auth/status`` — tells the browser whether sign-in is required and
/// whether the current cookie/header is valid (never returns the token).
pub async fn status(State(auth): State<PublicAuth>, headers: HeaderMap) -> Response {
    let expected = auth.current();
    let required = !expected.is_empty();
    let authenticated = !required || auth.is_authorized(&headers, &expected);
    let mut res = json_response(&AuthStatusResponse {
        required,
        authenticated,
    });
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// ``POST /auth`` — exchanges the shared API token for an ``HttpOnly``
/// ``SameSite=Strict`` browser session cookie (plus ``Secure`` when proxied
/// over HTTPS).
pub async fn login(
    State(auth): State<PublicAuth>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    let expected = auth.current();
    if expected.is_empty() {
        let mut res = json_response(&AuthStatusResponse {
            required: false,
            authenticated: true,
        });
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return res;
    }
    if !constant_time_eq(&expected, body.token.trim()) {
        return unauthorized();
    }
    let secure = if is_forwarded_https(&headers) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!("{COOKIE_NAME}={expected}; Path=/; HttpOnly; SameSite=Strict{secure}");
    let Ok(val) = HeaderValue::from_str(&cookie) else {
        let mut err = json_response(&AuthError {
            error: "Configured API token cannot be encoded in a session cookie.",
        });
        *err.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        err.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return err;
    };
    let mut res = json_response(&AuthStatusResponse {
        required: true,
        authenticated: true,
    });
    res.headers_mut().insert(header::SET_COOKIE, val);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// ``DELETE /auth`` — clears the browser session cookie.
pub async fn logout(State(auth): State<PublicAuth>, headers: HeaderMap) -> Response {
    let required = !auth.current().is_empty();
    let mut res = json_response(&AuthStatusResponse {
        required,
        authenticated: !required,
    });
    let cookie = if is_forwarded_https(&headers) {
        HeaderValue::from_static(
            "vigil_auth=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict; Secure",
        )
    } else {
        HeaderValue::from_static("vigil_auth=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict")
    };
    res.headers_mut().insert(header::SET_COOKIE, cookie);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arc_swap::ArcSwap;
    use axum::http::{HeaderMap, HeaderValue, header};
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::{PublicAuth, constant_time_eq, is_forwarded_https};

    #[test]
    fn accepts_bearer_basic_and_multi_cookie_tokens_and_rejects_bad_ones() {
        let auth = PublicAuth::new(Arc::new(ArcSwap::from_pointee("s3cr3t-token".into())));
        let expected = auth.current();

        let empty = HeaderMap::new();
        assert!(!auth.is_authorized(&empty, &expected));

        let mut bearer = HeaderMap::new();
        bearer.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer s3cr3t-token"),
        );
        assert!(auth.is_authorized(&bearer, &expected));

        let mut basic = HeaderMap::new();
        let encoded = STANDARD.encode("prometheus:s3cr3t-token");
        basic.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Basic {encoded}")).unwrap(),
        );
        assert!(auth.is_authorized(&basic, &expected));

        // Shadowed stale cookie followed by the valid cookie in a second header.
        let mut cookies = HeaderMap::new();
        cookies.append(
            header::COOKIE,
            HeaderValue::from_static("vigil_auth=stale-old-token; other=1"),
        );
        cookies.append(
            header::COOKIE,
            HeaderValue::from_static("vigil_auth=s3cr3t-token"),
        );
        assert!(auth.is_authorized(&cookies, &expected));

        let mut wrong = HeaderMap::new();
        wrong.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong"),
        );
        assert!(!auth.is_authorized(&wrong, &expected));
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));

        let mut proxied = HeaderMap::new();
        proxied.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
        assert!(is_forwarded_https(&proxied));
        assert!(!is_forwarded_https(&empty));
    }
}
