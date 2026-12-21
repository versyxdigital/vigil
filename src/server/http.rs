use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::AppState;
use super::metrics_export;
use crate::alerts;
use crate::history;

/// The Vue dashboard (``web/``), built by build.rs into ``web/dist``.
#[derive(Embed)]
#[folder = "web/dist/"]
struct Dashboard;

/// Formats the leading 16 bytes of a compile-time SHA-256 hash as a strong
/// quoted HTTP ``ETag``.
fn asset_etag(hash: [u8; 32]) -> String {
    let mut out = String::with_capacity(34);
    out.push('"');
    for byte in &hash[..16] {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out.push('"');
    out
}

/// Checks an incoming ``If-None-Match`` header against ``etag`` (supporting
/// wildcard ``*``, comma-separated lists, and weak/strong tags per RFC 9110).
fn if_none_match_hits(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    fn strip_weak(s: &str) -> &str {
        let trimmed = s.trim();
        trimmed.strip_prefix("W/").unwrap_or(trimmed)
    }
    let target = strip_weak(etag);
    raw.split(',')
        .map(str::trim)
        .any(|candidate| candidate == "*" || strip_weak(candidate) == target)
}

/// Serve a file from the dashboard build. Vite fingerprints everything
/// under ``assets/`` so it can be cached for good; the rest (index.html,
/// favicon, images) is revalidated with a compile-time ``ETag`` so reload
/// checks return ``304 Not Modified`` with zero body transfer.
fn embedded(path: &str, headers: &HeaderMap) -> Option<Response> {
    let file = Dashboard::get(path)?;
    let immutable = path.starts_with("assets/");
    let etag = (!immutable).then(|| asset_etag(file.metadata.sha256_hash()));
    if let Some(tag) = &etag
        && if_none_match_hits(headers, tag)
    {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        if let Ok(val) = HeaderValue::from_str(tag) {
            res.headers_mut().insert(header::ETAG, val);
        }
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return Some(res);
    }
    let mime = HeaderValue::from_str(file.metadata.mimetype())
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    let cache = if immutable {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-cache")
    };
    let mut res = Response::new(Body::from(file.data));
    res.headers_mut().insert(header::CONTENT_TYPE, mime);
    res.headers_mut().insert(header::CACHE_CONTROL, cache);
    if let Some(tag) = etag
        && let Ok(val) = HeaderValue::from_str(&tag)
    {
        res.headers_mut().insert(header::ETAG, val);
    }
    Some(res)
}

/// Any GET the API doesn't handle: a dashboard file if one matches, else
/// the dashboard itself so client-side routes survive a reload. Missing
/// fingerprinted assets stay a real 404 rather than a page of HTML.
pub async fn dashboard(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    if let Some(res) = embedded(path, &headers) {
        return res;
    }
    if path.starts_with("assets/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    embedded("index.html", &headers)
        .unwrap_or_else(|| (StatusCode::NOT_FOUND, "dashboard missing").into_response())
}

/// ``/control`` on the public server: there is no control API here.
pub async fn no_control() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

pub async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

#[derive(Serialize)]
struct WorkerResponse {
    id: Option<String>,
    url: Option<String>,
    message: String,
}

pub async fn create_worker(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let id = state.workers.issue();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let url = if host.is_empty() {
        None
    } else {
        Some(format!("ws://{host}/connect?id={id}"))
    };
    let body = WorkerResponse {
        id: Some(id),
        url,
        message: "Websocket connection ready (Worker expires in 5 seconds if unclaimed).".into(),
    };
    json_response(&body)
}

fn versioned_json(
    headers: &HeaderMap,
    current_gen: u64,
    fetch: impl FnOnce() -> (u64, Bytes),
) -> Response {
    if current_gen > 0 {
        let etag = format!("W/\"{current_gen}\"");
        if if_none_match_hits(headers, &etag) {
            let mut res = StatusCode::NOT_MODIFIED.into_response();
            if let Ok(val) = HeaderValue::from_str(&etag) {
                res.headers_mut().insert(header::ETAG, val);
            }
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            return res;
        }
    }
    let (generation, bytes) = fetch();
    let mut res = raw_json(bytes);
    if generation > 0 {
        let etag = format!("W/\"{generation}\"");
        if let Ok(val) = HeaderValue::from_str(&etag) {
            res.headers_mut().insert(header::ETAG, val);
        }
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    res
}

pub async fn system(State(state): State<AppState>, headers: HeaderMap) -> Response {
    state.demand.note_http_read();
    let current = state.sampler_json.generation();
    versioned_json(&headers, current, || {
        state.sampler_json.http_system_versioned()
    })
}

pub async fn network(State(state): State<AppState>, headers: HeaderMap) -> Response {
    state.demand.note_http_read();
    let current = state.sampler_json.generation();
    versioned_json(&headers, current, || state.sampler_json.network_versioned())
}

#[derive(Deserialize)]
pub struct HistoryQuery {
    points: Option<usize>,
}

pub async fn history(State(state): State<AppState>, Query(query): Query<HistoryQuery>) -> Response {
    let points = query.points.unwrap_or(history::CAPACITY);
    let interval_ms = state.push_interval_ms.load(Ordering::Acquire);
    let response = state.history.response(points, interval_ms);
    json_response(&response)
}

#[derive(Deserialize)]
pub struct EventsQuery {
    limit: Option<usize>,
}

pub async fn events(State(state): State<AppState>, Query(query): Query<EventsQuery>) -> Response {
    let limit = query.limit.unwrap_or(alerts::CAPACITY);
    json_response(&state.alerts.response(limit))
}

pub async fn probes(State(state): State<AppState>) -> Response {
    let result = state.probes.run().await;
    state.alerts.evaluate_probes_and_dispatch(&result.probes);
    json_response(&result)
}

/// Unauthenticated liveness / staleness probe for load balancers, Docker
/// ``HEALTHCHECK``, and Kubernetes. Returns only ``{"status":"ok"}`` (200) or
/// ``{"status":"stale"}`` (503) — never leaks host telemetry and never wakes
/// dormant background process scans.
pub async fn healthz(State(state): State<AppState>) -> Response {
    let interval = Duration::from_millis(state.push_interval_ms.load(Ordering::Acquire).max(100));
    let (status, body) = if state.stats.is_healthy(interval) {
        (StatusCode::OK, Bytes::from_static(br#"{"status":"ok"}"#))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Bytes::from_static(br#"{"status":"stale"}"#),
        )
    };
    let mut res = raw_json(body);
    *res.status_mut() = status;
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub async fn metrics(State(state): State<AppState>) -> Response {
    state.demand.note_http_read();
    let snapshot = state.sampler_json.latest_snapshot();
    let footprint = state.stats.snapshot();
    let cached_probes = state.probes.cached();
    let (alert_level, active_alerts) = state.alerts.summary_counts();
    let alerts_snoozed = state.alerts.is_snoozed();
    let text = metrics_export::render(
        &snapshot,
        &footprint,
        &cached_probes,
        alert_level,
        active_alerts,
        alerts_snoozed,
    );
    let mut res = Response::new(Body::from(text));
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(metrics_export::CONTENT_TYPE),
    );
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub fn json_response<T: Serialize>(value: &T) -> Response {
    match serde_json::to_vec(value) {
        Ok(bytes) => raw_json(Bytes::from(bytes)),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn raw_json(bytes: Bytes) -> Response {
    let mut res = Response::new(Body::from(bytes));
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};

    use super::{asset_etag, if_none_match_hits};

    #[test]
    fn if_none_match_handles_weak_strong_lists_and_wildcards() {
        let mut headers = HeaderMap::new();
        assert!(!if_none_match_hits(&headers, "W/\"7\""));

        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("W/\"7\""));
        assert!(if_none_match_hits(&headers, "W/\"7\""));
        assert!(if_none_match_hits(&headers, "\"7\""));
        assert!(!if_none_match_hits(&headers, "W/\"8\""));

        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("\"1\", W/\"7\", \"9\""),
        );
        assert!(if_none_match_hits(&headers, "W/\"7\""));

        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(if_none_match_hits(&headers, "W/\"99\""));

        let tag = asset_etag([0xab; 32]);
        assert_eq!(tag, format!("\"{}\"", "ab".repeat(16)));
    }
}
