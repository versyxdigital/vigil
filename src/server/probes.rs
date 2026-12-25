//! Shared, single-flight service probe runner supporting HTTP/HTTPS
//! (``HEAD`` with ``GET`` fallback on 405) and ``tcp://host:port`` checks,
//! hourly-cached TLS leaf certificate expiry inspection, and a bounded
//! in-memory outcome history for uptime percentages and sparklines.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::future::join_all;
use reqwest::{Client, Method, Url};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use serde::Serialize;
use time::{Date, Month, PrimitiveDateTime, Time};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};

use crate::config::{self, Probe};

/// How long a completed probe sweep is reused across concurrent dashboards,
/// compact windows, and background monitors before re-probing targets.
const PROBE_CACHE_TTL: Duration = Duration::from_secs(15);
/// How long an HTTPS host's leaf TLS certificate expiry is cached when known.
const TLS_CACHE_TTL: Duration = Duration::from_secs(3600);
/// Shorter negative cache TTL when a transient TLS handshake inspection fails.
const TLS_NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(120);
/// Upper bound on cached TLS host entries so config churn cannot leak memory.
const MAX_TLS_CACHE_ENTRIES: usize = 128;
/// Safety caps on the inspection-only TLS handshake against tarpit peers.
const MAX_TLS_HANDSHAKE_BYTES: usize = 64 * 1024;
const MAX_TLS_HANDSHAKE_STEPS: usize = 64;
/// Bounded outcome ring kept per configured probe for uptime percentage.
const PROBE_HISTORY_CAP: usize = 60;
/// Number of recent latency samples exposed on the wire per probe.
const WIRE_HISTORY_POINTS: usize = 30;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProbeResult {
    pub name: String,
    pub url: String,
    pub ok: bool,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub error: Option<String>,
    /// Configured expected HTTP status specification when customised (omitted
    /// when using the default ``2xx``/``3xx`` rule or for ``tcp://`` probes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_status: Option<String>,
    /// Days remaining until the HTTPS leaf certificate expires (negative if
    /// already expired). Omitted for HTTP/TCP probes or when unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_expiry_days: Option<i64>,
    /// Rolling uptime percentage across up to the last 60 probe outcomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_percent: Option<f64>,
    /// Recent latency samples (newest last; ``None`` = failed check).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history_ms: Vec<Option<u64>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProbesResponse {
    pub probes: Vec<ProbeResult>,
}

#[derive(Clone, PartialEq, Eq)]
struct ProbeConfigKey {
    probes: Vec<(String, String, Option<String>)>,
    timeout_ms: u64,
}

impl ProbeConfigKey {
    fn from_settings(probes: &[Probe], timeout: Duration) -> Self {
        Self {
            probes: probes
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        p.url.clone(),
                        config::normalise_expected_status(p.expected_status.as_deref()),
                    )
                })
                .collect(),
            timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
        }
    }
}

struct CachedRun {
    key: ProbeConfigKey,
    fetched_at: Instant,
    results: Vec<ProbeResult>,
}

struct TlsCacheEntry {
    not_after_unix: Option<i64>,
    checked_at: Instant,
}

#[derive(Default)]
struct RunnerState {
    in_flight: bool,
    /// Monotonic configuration epoch incremented by ``invalidate`` and
    /// ``clear_empty`` so an in-flight sweep from superseded settings cannot
    /// resurrect deleted probe results, history, or revision notifications.
    generation: u64,
    cached: Option<CachedRun>,
    history: HashMap<(String, String), VecDeque<Option<u64>>>,
    tls_cache: HashMap<(String, u16), TlsCacheEntry>,
}

enum SweepOutcome {
    Fresh(ProbesResponse),
    /// The sweep was superseded by ``invalidate`` or ``clear_empty`` while
    /// waiting or in-flight; carries the current cached fallback if present.
    Stale(Option<Vec<ProbeResult>>),
}

/// Shared probe runner deduplicating concurrent ``/probes`` sweeps across the
/// public server, private listener, compact window, and background monitor.
pub struct ProbeRunner {
    client: Client,
    ttl: Duration,
    inner: Mutex<RunnerState>,
    notify: Notify,
    revision_tx: watch::Sender<u64>,
    /// Whether the most recently applied or peeked settings list at least one
    /// probe, letting background timers skip idle polling when none are set.
    configured: AtomicBool,
}

/// RAII guard ensuring ``in_flight`` always clears and notifies waiting
/// callers even if the leader future is dropped or cancelled mid-sweep.
struct InFlightGuard<'a> {
    runner: &'a ProbeRunner,
    disarmed: bool,
}

impl<'a> InFlightGuard<'a> {
    fn new(runner: &'a ProbeRunner) -> Self {
        Self {
            runner,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.disarmed {
            let mut inner = self
                .runner
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            inner.in_flight = false;
            drop(inner);
            self.runner.notify.notify_waiters();
        }
    }
}

impl ProbeRunner {
    pub fn new(client: Client) -> Self {
        Self::with_ttl(client, PROBE_CACHE_TTL)
    }

    pub fn with_ttl(client: Client, ttl: Duration) -> Self {
        let (revision_tx, _) = watch::channel(0u64);
        Self {
            client,
            ttl,
            inner: Mutex::new(RunnerState::default()),
            notify: Notify::new(),
            revision_tx,
            configured: AtomicBool::new(false),
        }
    }

    /// Records whether settings currently list any service checks so idle
    /// background timers avoid unnecessary disk reads and sweeps when empty.
    pub fn set_configured(&self, has_probes: bool) {
        let _inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        self.configured.store(has_probes, Ordering::Release);
    }

    /// Whether the most recently loaded, saved, or peeked settings contained
    /// at least one service check.
    pub fn has_configured(&self) -> bool {
        self.configured.load(Ordering::Acquire)
    }

    /// Clears cached results and probe history when all configured checks are
    /// removed, caching an empty sweep, advancing ``generation`` so any
    /// in-flight sweep cannot resurrect deleted probes, waking queued waiters,
    /// and bumping ``revision_tx`` once if previous results were present so
    /// open compact/HUD views clear cleanly.
    pub fn clear_empty(&self, timeout: Duration) {
        let changed = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            self.configured.store(false, Ordering::Release);
            inner.generation = inner.generation.wrapping_add(1);
            let changed = inner.cached.as_ref().is_none_or(|c| !c.results.is_empty())
                || !inner.history.is_empty();
            inner.history.clear();
            inner.cached = Some(CachedRun {
                key: ProbeConfigKey::from_settings(&[], timeout),
                fetched_at: Instant::now(),
                results: Vec::new(),
            });
            changed
        };
        self.notify.notify_waiters();
        if changed {
            self.revision_tx
                .send_modify(|rev| *rev = rev.wrapping_add(1));
        }
    }

    /// Watches a monotonic revision bumped whenever a fresh probe sweep
    /// finishes (used by the compact/HUD window to pick up degraded services
    /// from background probe sweeps without extra polling).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn subscribe_revision(&self) -> watch::Receiver<u64> {
        self.revision_tx.subscribe()
    }

    /// Invalidates the cached probe sweep and advances ``generation`` so the
    /// next request probes targets immediately and any in-flight sweep from
    /// prior settings is discarded.
    pub fn invalidate(&self) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.generation = inner.generation.wrapping_add(1);
            inner.cached = None;
        }
        self.notify.notify_waiters();
    }

    /// Atomically marks probes configured, advances ``generation``, clears the
    /// cached sweep, wakes queued waiters, and notifies ``revision_tx``
    /// watchers so open compact/HUD windows re-probe immediately once updated
    /// ``settings.json`` checks are persisted on disk.
    pub fn reload_configured(&self) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            self.configured.store(true, Ordering::Release);
            inner.generation = inner.generation.wrapping_add(1);
            inner.cached = None;
        }
        self.notify.notify_waiters();
        self.revision_tx
            .send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    /// Non-blocking snapshot of the most recently completed probe results,
    /// used by ``GET /metrics`` and diagnostics without triggering outbound
    /// network I/O on scrape.
    pub fn cached(&self) -> Vec<ProbeResult> {
        self.cached_if_present().unwrap_or_default()
    }

    /// Non-blocking snapshot of cached probe results, returning ``None`` when
    /// no sweep has completed yet or the cache was just invalidated so callers
    /// (such as ``WM_PROBES_REV``) can distinguish "invalidated" from "0
    /// configured probes".
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn cached_if_present(&self) -> Option<Vec<ProbeResult>> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.cached.as_ref().map(|c| c.results.clone())
    }

    /// Returns true when no probe sweep is cached or the cached sweep is older
    /// than ``max_age``.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn is_stale(&self, max_age: Duration) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner
            .cached
            .as_ref()
            .is_none_or(|c| c.fetched_at.elapsed() >= max_age)
    }

    /// Runs (or shares an in-flight/cached sweep of) the probes currently
    /// configured in ``settings.json``.
    pub async fn run(&self) -> ProbesResponse {
        for _ in 0..3 {
            let start_gen = {
                let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                inner.generation
            };
            let settings = config::peek_settings_off_thread().await;
            let stale_after_peek = {
                let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                if inner.generation != start_gen {
                    true
                } else {
                    self.configured
                        .store(!settings.probes.is_empty(), Ordering::Release);
                    false
                }
            };
            if stale_after_peek {
                continue;
            }
            let timeout = probe_timeout(settings.probe_timeout);
            match self
                .run_targets_checked(settings.probes, timeout, Some(start_gen))
                .await
            {
                SweepOutcome::Fresh(response) => return response,
                SweepOutcome::Stale(Some(fallback)) => {
                    return ProbesResponse { probes: fallback };
                }
                SweepOutcome::Stale(None) => {
                    // Cache was invalidated for updated non-empty probes;
                    // re-peek once so the caller gets fresh results.
                }
            }
        }
        ProbesResponse {
            probes: self.cached(),
        }
    }

    /// Single-flight execution over an explicit probe list and timeout.
    #[cfg(test)]
    pub async fn run_targets(&self, probes: Vec<Probe>, timeout: Duration) -> ProbesResponse {
        match self.run_targets_checked(probes, timeout, None).await {
            SweepOutcome::Fresh(response) => response,
            SweepOutcome::Stale(fallback) => ProbesResponse {
                probes: fallback.unwrap_or_default(),
            },
        }
    }

    async fn run_targets_checked(
        &self,
        probes: Vec<Probe>,
        timeout: Duration,
        expected_gen: Option<u64>,
    ) -> SweepOutcome {
        let key = ProbeConfigKey::from_settings(&probes, timeout);
        let expected_gen = expected_gen.unwrap_or_else(|| {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.generation
        });
        loop {
            let mut notified = std::pin::pin!(self.notify.notified());
            enum Acquire {
                Wait,
                Cached(Vec<ProbeResult>),
                Stale(Option<Vec<ProbeResult>>),
                EmptyDone { changed: bool },
                Run,
            }
            let action = {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                if inner.generation != expected_gen {
                    Acquire::Stale(inner.cached.as_ref().map(|c| c.results.clone()))
                } else if let Some(cached) = &inner.cached
                    && cached.key == key
                    && cached.fetched_at.elapsed() < self.ttl
                {
                    Acquire::Cached(cached.results.clone())
                } else if inner.in_flight {
                    // Register on Notify BEFORE releasing the mutex so a leader
                    // finishing right after unlock cannot drop the wakeup.
                    notified.as_mut().enable();
                    Acquire::Wait
                } else if probes.is_empty() {
                    let changed = inner.cached.as_ref().is_none_or(|c| !c.results.is_empty())
                        || !inner.history.is_empty();
                    inner.history.clear();
                    inner.cached = Some(CachedRun {
                        key: key.clone(),
                        fetched_at: Instant::now(),
                        results: Vec::new(),
                    });
                    Acquire::EmptyDone { changed }
                } else {
                    inner.in_flight = true;
                    Acquire::Run
                }
            };
            match action {
                Acquire::Wait => {
                    notified.await;
                    continue;
                }
                Acquire::Cached(results) => {
                    return SweepOutcome::Fresh(ProbesResponse { probes: results });
                }
                Acquire::Stale(fallback) => return SweepOutcome::Stale(fallback),
                Acquire::EmptyDone { changed } => {
                    self.notify.notify_waiters();
                    if changed {
                        self.revision_tx
                            .send_modify(|rev| *rev = rev.wrapping_add(1));
                    }
                    return SweepOutcome::Fresh(ProbesResponse { probes: Vec::new() });
                }
                Acquire::Run => break,
            }
        }

        let mut guard = InFlightGuard::new(self);
        let tasks = probes.iter().map(|p| {
            let cached_tls = self.cached_tls_for(&p.url);
            probe_one(
                &self.client,
                p.name.clone(),
                p.url.clone(),
                p.expected_status.clone(),
                timeout,
                cached_tls,
            )
        });
        let raw_results = join_all(tasks).await;

        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let outcome = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.generation != expected_gen {
                // Settings changed mid-sweep (``clear_empty`` or ``invalidate``):
                // discard stale results without modifying history, cache, or
                // revision notifications.
                let fallback = inner.cached.as_ref().map(|c| c.results.clone());
                inner.in_flight = false;
                SweepOutcome::Stale(fallback)
            } else {
                let mut active_keys = Vec::with_capacity(raw_results.len());
                let mut out = Vec::with_capacity(raw_results.len());

                for (mut result, fresh_tls) in raw_results {
                    if let Some((host, port, not_after)) = fresh_tls {
                        let cache_key = (host.clone(), port);
                        // Do not overwrite a still-fresh known expiry with a transient
                        // inspection failure.
                        let preserve_known = not_after.is_none()
                            && inner.tls_cache.get(&cache_key).is_some_and(|prev| {
                                prev.not_after_unix.is_some()
                                    && prev.checked_at.elapsed() < TLS_CACHE_TTL
                            });
                        if preserve_known {
                            if let Some(ts) = inner
                                .tls_cache
                                .get(&cache_key)
                                .and_then(|e| e.not_after_unix)
                            {
                                result.tls_expiry_days = Some(days_until(ts, now_unix));
                            }
                        } else {
                            if inner.tls_cache.len() >= MAX_TLS_CACHE_ENTRIES
                                && !inner.tls_cache.contains_key(&cache_key)
                            {
                                inner.tls_cache.retain(|_, v| {
                                    let ttl = if v.not_after_unix.is_some() {
                                        TLS_CACHE_TTL
                                    } else {
                                        TLS_NEGATIVE_CACHE_TTL
                                    };
                                    v.checked_at.elapsed() < ttl
                                });
                                if inner.tls_cache.len() >= MAX_TLS_CACHE_ENTRIES
                                    && let Some(oldest) = inner
                                        .tls_cache
                                        .iter()
                                        .min_by_key(|(_, v)| v.checked_at)
                                        .map(|(k, _)| k.clone())
                                {
                                    inner.tls_cache.remove(&oldest);
                                }
                            }
                            inner.tls_cache.insert(
                                cache_key,
                                TlsCacheEntry {
                                    not_after_unix: not_after,
                                    checked_at: Instant::now(),
                                },
                            );
                            result.tls_expiry_days = not_after.map(|ts| days_until(ts, now_unix));
                        }
                    }

                    let hist_key = (result.name.clone(), result.url.clone());
                    active_keys.push(hist_key.clone());
                    let ring = inner
                        .history
                        .entry(hist_key)
                        .or_insert_with(|| VecDeque::with_capacity(PROBE_HISTORY_CAP));
                    if ring.len() >= PROBE_HISTORY_CAP {
                        ring.pop_front();
                    }
                    ring.push_back(result.ok.then_some(result.latency_ms));

                    let total = ring.len();
                    let up = ring.iter().filter(|entry| entry.is_some()).count();
                    if total > 0 {
                        result.uptime_percent =
                            Some(((up as f64 / total as f64) * 1000.0).round() / 10.0);
                    }
                    let skip = ring.len().saturating_sub(WIRE_HISTORY_POINTS);
                    result.history_ms = ring.iter().skip(skip).copied().collect();
                    out.push(result);
                }

                // Prune history for removed checks so memory stays strictly bounded.
                inner.history.retain(|k, _| active_keys.contains(k));
                inner.cached = Some(CachedRun {
                    key,
                    fetched_at: Instant::now(),
                    results: out.clone(),
                });
                inner.in_flight = false;
                SweepOutcome::Fresh(ProbesResponse { probes: out })
            }
        };
        guard.disarm();
        drop(guard);
        self.notify.notify_waiters();
        if matches!(outcome, SweepOutcome::Fresh(_)) {
            self.revision_tx
                .send_modify(|rev| *rev = rev.wrapping_add(1));
        }

        outcome
    }

    /// Returns cached TLS expiry for ``url`` if it is an ``https://`` URL
    /// checked within its positive (1 h) or negative (2 m) TTL. ``None`` means
    /// "not cached / needs check".
    fn cached_tls_for(&self, url: &str) -> Option<Option<i64>> {
        let (host, port) = https_host_port(url)?;
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = inner.tls_cache.get(&(host, port))?;
        let ttl = if entry.not_after_unix.is_some() {
            TLS_CACHE_TTL
        } else {
            TLS_NEGATIVE_CACHE_TTL
        };
        (entry.checked_at.elapsed() < ttl).then_some(entry.not_after_unix)
    }
}

/// How long each check may take, from the file's ``probe_timeout``. The
/// file can be edited by hand, so any number is accepted: one outside the
/// range Settings allows (0.1 to 120 s) is brought inside it, and one
/// that isn't a number at all (NaN, infinity) means the default 5 s.
/// ``Duration::from_secs_f64`` would panic on a negative, huge or
/// non-finite value, and a release build aborts on a panic.
pub(crate) fn probe_timeout(secs: f64) -> Duration {
    let secs = if secs.is_finite() {
        secs.clamp(config::MIN_PROBE_TIMEOUT, config::MAX_PROBE_TIMEOUT)
    } else {
        config::DEFAULT_PROBE_TIMEOUT
    };
    Duration::from_secs_f64(secs)
}

fn days_until(not_after_unix: i64, now_unix: i64) -> i64 {
    not_after_unix.saturating_sub(now_unix).div_euclid(86_400)
}

fn https_host_port(url: &str) -> Option<(String, u16)> {
    let parsed = Url::parse(url).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("https") {
        return None;
    }
    let raw_host = parsed.host_str()?;
    // Strip brackets around IPv6 literals so both ServerName::try_from and
    // TcpStream::connect accept the host directly.
    let host = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host)
        .to_ascii_lowercase();
    let port = parsed.port_or_known_default().unwrap_or(443);
    Some((host, port))
}

async fn probe_one(
    client: &Client,
    name: String,
    url: String,
    expected_status: Option<String>,
    timeout: Duration,
    cached_tls: Option<Option<i64>>,
) -> (ProbeResult, Option<(String, u16, Option<i64>)>) {
    if let Some((host, port)) = config::parse_tcp_target(&url) {
        let started = Instant::now();
        let connected =
            tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), port))).await;
        let latency_ms = started.elapsed().as_millis() as u64;
        let result = match connected {
            Ok(Ok(_stream)) => ProbeResult {
                name,
                url,
                ok: true,
                status_code: None,
                latency_ms,
                error: None,
                expected_status: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
            Ok(Err(e)) => ProbeResult {
                name,
                url,
                ok: false,
                status_code: None,
                latency_ms,
                error: Some(e.to_string()),
                expected_status: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
            Err(_) => ProbeResult {
                name,
                url,
                ok: false,
                status_code: None,
                latency_ms,
                error: Some("connection timed out".into()),
                expected_status: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
        };
        return (result, None);
    }

    // Only apply a custom expected status when it parses validly; hand-edited
    // invalid specs fall back safely to standard 2xx/3xx without panicking.
    let custom_expected = config::normalise_expected_status(expected_status.as_deref())
        .filter(|spec| config::parse_expected_status(spec).is_ok_and(|r| !r.is_empty()));

    let started = Instant::now();
    let response = client
        .request(Method::HEAD, &url)
        .timeout(timeout)
        .send()
        .await;

    let elapsed_ms = || started.elapsed().as_millis() as u64;

    let response = match response {
        Ok(r)
            if r.status().as_u16() == 405
                && !config::matches_expected_status(405, custom_expected.as_deref()) =>
        {
            // HEAD denied — fall back to GET unless 405 itself is matched by
            // ``expected_status``. We don't read the body; status + latency
            // are all we care about.
            client
                .request(Method::GET, &url)
                .timeout(timeout)
                .send()
                .await
        }
        other => other,
    };

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let (mut result, probe_ok, timed_out) = match response {
        Ok(r) => {
            let code = r.status().as_u16();
            let ok = config::matches_expected_status(code, custom_expected.as_deref());
            let error = if ok {
                None
            } else {
                custom_expected
                    .as_ref()
                    .map(|spec| format!("expected {spec}"))
            };
            (
                ProbeResult {
                    name,
                    url: url.clone(),
                    ok,
                    status_code: Some(code),
                    latency_ms: elapsed_ms(),
                    error,
                    expected_status: custom_expected.clone(),
                    tls_expiry_days: None,
                    uptime_percent: None,
                    history_ms: Vec::new(),
                },
                ok,
                false,
            )
        }
        Err(e) => {
            let timed_out = e.is_timeout();
            let status_code = e.status().map(|s| s.as_u16());
            (
                ProbeResult {
                    name,
                    url: url.clone(),
                    ok: false,
                    status_code,
                    latency_ms: elapsed_ms(),
                    error: Some(e.without_url().to_string()),
                    expected_status: custom_expected.clone(),
                    tls_expiry_days: None,
                    uptime_percent: None,
                    history_ms: Vec::new(),
                },
                false,
                timed_out,
            )
        }
    };

    let mut fresh_tls = None;
    if let Some((host, port)) = https_host_port(&url) {
        if let Some(not_after) = cached_tls {
            result.tls_expiry_days = not_after.map(|ts| days_until(ts, now_unix));
        } else if probe_ok || !timed_out {
            // Inspect expired/invalid certificates too (reqwest rejects them
            // quickly without timing out), while skipping extra handshakes on
            // dead hosts that already timed out.
            let tls_timeout = if probe_ok {
                timeout.min(Duration::from_secs(5))
            } else {
                timeout.min(Duration::from_secs(2))
            };
            let not_after = fetch_tls_not_after_unix(&host, port, tls_timeout).await;
            result.tls_expiry_days = not_after.map(|ts| days_until(ts, now_unix));
            fresh_tls = Some((host, port, not_after));
        }
    }

    (result, fresh_tls)
}

/// Captures only the peer's leaf certificate DER during an inspection-only
/// handshake; no HTTP request or secret is ever written to this socket, and
/// full certificate verification is performed by ``reqwest``'s normal probe.
#[derive(Debug)]
struct LeafCaptureVerifier;

impl ServerCertVerifier for LeafCaptureVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn tls_inspect_config() -> Option<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let config = ClientConfig::builder()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(LeafCaptureVerifier))
                .with_no_client_auth();
            Some(Arc::new(config))
        })
        .clone()
}

/// Performs a lightweight TLS ClientHello/ServerHello handshake solely to
/// read the leaf X.509 certificate's ``Validity.notAfter`` Unix timestamp.
async fn fetch_tls_not_after_unix(host: &str, port: u16, timeout: Duration) -> Option<i64> {
    let config = tls_inspect_config()?;
    let server_name = ServerName::try_from(host.to_string()).ok()?;
    tokio::time::timeout(timeout, async move {
        let mut stream = TcpStream::connect((host, port)).await.ok()?;
        let mut conn = ClientConnection::new(config, server_name).ok()?;
        let mut out_buf = Vec::with_capacity(512);
        let mut in_buf = [0u8; 4096];
        let mut total_read = 0usize;

        for _ in 0..MAX_TLS_HANDSHAKE_STEPS {
            while conn.wants_write() {
                out_buf.clear();
                let written = conn.write_tls(&mut out_buf).ok()?;
                if written == 0 || out_buf.is_empty() {
                    return None;
                }
                stream.write_all(&out_buf).await.ok()?;
            }
            if let Some(certs) = conn.peer_certificates()
                && let Some(leaf) = certs.first()
            {
                return parse_cert_not_after_unix(leaf.as_ref());
            }
            if !conn.is_handshaking() {
                return None;
            }
            let n = stream.read(&mut in_buf).await.ok()?;
            if n == 0 {
                return None;
            }
            total_read = total_read.saturating_add(n);
            if total_read > MAX_TLS_HANDSHAKE_BYTES {
                return None;
            }
            let mut slice = &in_buf[..n];
            while !slice.is_empty() {
                let consumed = conn.read_tls(&mut slice).ok()?;
                if consumed == 0 {
                    return None;
                }
                conn.process_new_packets().ok()?;
                if let Some(certs) = conn.peer_certificates()
                    && let Some(leaf) = certs.first()
                {
                    return parse_cert_not_after_unix(leaf.as_ref());
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// Minimal bounds-checked ASN.1 DER reader for X.509 ``Validity.notAfter``.
fn read_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first_len, rest) = rest.split_first()?;
    let (len, rest) = if first_len & 0x80 == 0 {
        (usize::from(first_len), rest)
    } else {
        let count = usize::from(first_len & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let mut len = 0usize;
        for &b in &rest[..count] {
            len = (len << 8) | usize::from(b);
        }
        (len, &rest[count..])
    };
    if rest.len() < len {
        return None;
    }
    Some((tag, &rest[..len], &rest[len..]))
}

/// Extracts ``Validity.notAfter`` (Unix timestamp in seconds) from a DER-encoded
/// X.509 certificate without external ASN.1 dependencies.
pub(crate) fn parse_cert_not_after_unix(der: &[u8]) -> Option<i64> {
    // Certificate ::= SEQUENCE { tbsCertificate SEQUENCE, ... }
    let (tag, cert_body, _) = read_tlv(der)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, mut tbs, _) = read_tlv(cert_body)?;
    if tag != 0x30 {
        return None;
    }
    // Optional explicit [0] version.
    if tbs.first() == Some(&0xA0) {
        let (_, _, rest) = read_tlv(tbs)?;
        tbs = rest;
    }
    // serialNumber (INTEGER), signature (SEQUENCE), issuer (SEQUENCE)
    for expected_tag in [0x02u8, 0x30, 0x30] {
        let (t, _, rest) = read_tlv(tbs)?;
        if t != expected_tag {
            return None;
        }
        tbs = rest;
    }
    // validity ::= SEQUENCE { notBefore Time, notAfter Time }
    let (tag, validity, _) = read_tlv(tbs)?;
    if tag != 0x30 {
        return None;
    }
    let (_, _, rest) = read_tlv(validity)?;
    let (time_tag, time_bytes, _) = read_tlv(rest)?;
    let text = std::str::from_utf8(time_bytes).ok()?;
    parse_asn1_time(time_tag, text)
}

fn parse_asn1_time(tag: u8, text: &str) -> Option<i64> {
    let s = text.strip_suffix('Z')?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest): (i32, &str) = match tag {
        // UTCTime: YYMMDDHHMMSSZ (RFC 5280: 00-49 -> 2000-2049, 50-99 -> 1950-1999)
        0x17 if s.len() == 12 => {
            let yy: i32 = s.get(0..2)?.parse().ok()?;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, s.get(2..)?)
        }
        // GeneralizedTime: YYYYMMDDHHMMSSZ
        0x18 if s.len() == 14 => {
            let year: i32 = s.get(0..4)?.parse().ok()?;
            (year, s.get(4..)?)
        }
        _ => return None,
    };
    let month_num: u8 = rest.get(0..2)?.parse().ok()?;
    let day: u8 = rest.get(2..4)?.parse().ok()?;
    let hour: u8 = rest.get(4..6)?.parse().ok()?;
    let minute: u8 = rest.get(6..8)?.parse().ok()?;
    let second: u8 = rest.get(8..10)?.parse().ok()?;

    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let clock = Time::from_hms(hour, minute, second).ok()?;
    Some(
        PrimitiveDateTime::new(date, clock)
            .assume_utc()
            .unix_timestamp(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::net::TcpListener;

    use super::{ProbeRunner, parse_cert_not_after_unix, probe_timeout};
    use crate::config::Probe;

    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 128 {
            out.push(body.len() as u8);
        } else {
            let len = body.len();
            let bytes = len.to_be_bytes();
            let first = bytes
                .iter()
                .position(|&b| b != 0)
                .unwrap_or(bytes.len() - 1);
            let slice = &bytes[first..];
            out.push(0x80 | slice.len() as u8);
            out.extend_from_slice(slice);
        }
        out.extend_from_slice(body);
        out
    }

    fn synthetic_cert(with_version: bool, not_after_tag: u8, not_after: &str) -> Vec<u8> {
        let mut tbs = Vec::new();
        if with_version {
            tbs.extend(der_tlv(0xA0, &der_tlv(0x02, &[0x02])));
        }
        tbs.extend(der_tlv(0x02, &[0x01])); // serial
        tbs.extend(der_tlv(0x30, &[])); // signature
        tbs.extend(der_tlv(0x30, &[])); // issuer
        let mut validity = Vec::new();
        validity.extend(der_tlv(0x17, b"260101000000Z"));
        validity.extend(der_tlv(not_after_tag, not_after.as_bytes()));
        tbs.extend(der_tlv(0x30, &validity));
        der_tlv(0x30, &der_tlv(0x30, &tbs))
    }

    #[test]
    fn parses_x509_utctime_and_generalized_time_safely() {
        let utc = synthetic_cert(true, 0x17, "270615120000Z");
        // 2027-06-15T12:00:00Z
        assert_eq!(parse_cert_not_after_unix(&utc), Some(1_813_060_800));

        let gen_time = synthetic_cert(false, 0x18, "20510102030405Z");
        assert!(parse_cert_not_after_unix(&gen_time).unwrap() > 2_556_000_000);

        // Truncated, malformed, or signed-digit DER never panics.
        assert_eq!(parse_cert_not_after_unix(&[]), None);
        assert_eq!(parse_cert_not_after_unix(&utc[..10]), None);
        assert_eq!(
            parse_cert_not_after_unix(&[0x30, 0x85, 1, 2, 3, 4, 5]),
            None
        );
        let signed = synthetic_cert(true, 0x17, "+70615120000Z");
        assert_eq!(parse_cert_not_after_unix(&signed), None);

        // IPv6 HTTPS hosts strip brackets for ServerName and TcpStream::connect.
        assert_eq!(
            super::https_host_port("https://[::1]:8443/health"),
            Some(("::1".into(), 8443))
        );
    }

    #[test]
    fn a_timeout_in_range_is_used_as_it_is() {
        assert_eq!(probe_timeout(5.0), Duration::from_secs(5));
        assert_eq!(probe_timeout(2.5), Duration::from_millis(2500));
        assert_eq!(probe_timeout(0.1), Duration::from_millis(100));
        assert_eq!(probe_timeout(120.0), Duration::from_secs(120));
    }

    #[test]
    fn any_hand_edited_timeout_becomes_a_duration_without_panicking() {
        let shortest = Duration::from_millis(100);
        let longest = Duration::from_secs(120);
        let default = Duration::from_secs(5);
        assert_eq!(probe_timeout(0.01), shortest);
        assert_eq!(probe_timeout(0.0), shortest);
        assert_eq!(probe_timeout(-0.0), shortest);
        assert_eq!(probe_timeout(-3.0), shortest);
        assert_eq!(probe_timeout(f64::MIN), shortest);
        assert_eq!(probe_timeout(600.0), longest);
        assert_eq!(probe_timeout(1.9e19), longest);
        assert_eq!(probe_timeout(1e300), longest);
        assert_eq!(probe_timeout(f64::MAX), longest);
        assert_eq!(probe_timeout(f64::NAN), default);
        assert_eq!(probe_timeout(f64::INFINITY), default);
        assert_eq!(probe_timeout(f64::NEG_INFINITY), default);
    }

    #[tokio::test]
    async fn tcp_probes_single_flight_cache_and_history_work() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move {
            let mut count = 0usize;
            while let Ok((_sock, _)) = listener.accept().await {
                count += 1;
            }
            count
        });

        let runner = Arc::new(ProbeRunner::with_ttl(
            crate::server::probes_client().unwrap(),
            Duration::from_secs(30),
        ));
        let mut rev_rx = runner.subscribe_revision();
        assert_eq!(*rev_rx.borrow(), 0);
        assert_eq!(runner.cached_if_present(), None);
        assert!(runner.is_stale(Duration::from_secs(30)));
        let targets = vec![Probe {
            name: "Local TCP".into(),
            url: format!("tcp://127.0.0.1:{port}"),
            expected_status: None,
        }];

        // Concurrent calls share a single sweep, and follow-up hits the TTL cache.
        let (a, b) = tokio::join!(
            runner.run_targets(targets.clone(), Duration::from_secs(2)),
            runner.run_targets(targets.clone(), Duration::from_secs(2)),
        );
        assert!(a.probes[0].ok);
        assert_eq!(a.probes[0].status_code, None);
        assert_eq!(a.probes[0].uptime_percent, Some(100.0));
        assert_eq!(a.probes[0].history_ms.len(), 1);
        assert_eq!(b.probes[0].history_ms.len(), 1);
        assert_eq!(runner.cached().len(), 1);
        assert_eq!(runner.cached_if_present().map(|v| v.len()), Some(1));
        assert!(!runner.is_stale(Duration::from_secs(30)));
        assert!(rev_rx.has_changed().unwrap());
        assert_eq!(*rev_rx.borrow_and_update(), 1);

        // Invalidating clears ``cached_if_present`` (``None``) and marks stale.
        runner.invalidate();
        assert_eq!(runner.cached_if_present(), None);
        assert!(runner.is_stale(Duration::from_secs(30)));
        let c = runner
            .run_targets(targets.clone(), Duration::from_secs(2))
            .await;
        assert!(c.probes[0].ok);
        assert_eq!(c.probes[0].history_ms.len(), 2);
        assert_eq!(*rev_rx.borrow_and_update(), 2);

        // Sweeping with 0 configured targets caches ``Some(vec![])``, distinct from ``None``.
        let empty = runner.run_targets(Vec::new(), Duration::from_secs(2)).await;
        assert!(empty.probes.is_empty());
        assert_eq!(runner.cached_if_present(), Some(Vec::new()));
        assert_eq!(*rev_rx.borrow_and_update(), 3);

        // A follow-up empty sweep (e.g. with a different timeout) stays quiet without
        // bumping ``revision_tx`` spuriously while already empty.
        let still_empty = runner.run_targets(Vec::new(), Duration::from_secs(5)).await;
        assert!(still_empty.probes.is_empty());
        assert!(!rev_rx.has_changed().unwrap());

        // Cancelling an in-flight leader wakes a waiter via InFlightGuard.
        runner.invalidate();
        let slow_runner = runner.clone();
        let slow_targets = targets.clone();
        let leader = tokio::spawn(async move {
            slow_runner
                .run_targets(slow_targets, Duration::from_secs(2))
                .await
        });
        leader.abort();
        let _ = leader.await;
        let recovered = runner.run_targets(targets, Duration::from_secs(2)).await;
        assert!(recovered.probes[0].ok);

        accept_task.abort();
    }

    #[tokio::test]
    async fn clear_empty_and_in_flight_generation_prevent_stale_probe_resurrection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::oneshot;

        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();

        let server = tokio::spawn(async move {
            let mut accepted_tx = Some(accepted_tx);
            let mut release_rx = Some(release_rx);
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                if let Some(tx) = accepted_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = release_rx.take() {
                    let _ = rx.await;
                }
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        let runner = Arc::new(ProbeRunner::with_ttl(
            crate::server::probes_client().unwrap(),
            Duration::from_secs(30),
        ));
        let mut rev_rx = runner.subscribe_revision();
        runner.set_configured(true);
        let targets = vec![Probe {
            name: "Slow HTTP".into(),
            url: format!("http://127.0.0.1:{port}/health"),
            expected_status: None,
        }];

        // Launch an in-flight sweep plus a queued waiter on the same target.
        let r1 = runner.clone();
        let t1 = targets.clone();
        let leader = tokio::spawn(async move { r1.run_targets(t1, Duration::from_secs(5)).await });
        accepted_rx.await.unwrap();
        let r2 = runner.clone();
        let t2 = targets.clone();
        let waiter = tokio::spawn(async move { r2.run_targets(t2, Duration::from_secs(5)).await });
        tokio::task::yield_now().await;

        // Removing all checks mid-flight clears the cache, marks unconfigured,
        // wakes queued waiters immediately, and bumps ``revision_tx`` once.
        runner.clear_empty(Duration::from_secs(5));
        assert!(!runner.has_configured());
        assert_eq!(runner.cached_if_present(), Some(Vec::new()));
        assert!(rev_rx.has_changed().unwrap());
        let rev_after_clear = *rev_rx.borrow_and_update();

        // The queued waiter must return empty immediately without waiting for
        // the superseded in-flight leader's server response.
        let waiter_res = tokio::time::timeout(Duration::from_millis(500), waiter)
            .await
            .expect("queued waiter should wake immediately on clear_empty")
            .unwrap();
        assert!(waiter_res.probes.is_empty());

        // Calling ``clear_empty`` again when already empty is a no-op on revision.
        runner.clear_empty(Duration::from_secs(5));
        assert!(!rev_rx.has_changed().unwrap());

        // Release the slow server response; the superseded leader must discard
        // its results and leave cache, history, and revision untouched.
        let _ = release_tx.send(());
        let leader_res = leader.await.unwrap();
        assert!(leader_res.probes.is_empty());
        assert!(!runner.has_configured());
        assert_eq!(runner.cached_if_present(), Some(Vec::new()));
        assert!(!rev_rx.has_changed().unwrap());
        assert_eq!(*rev_rx.borrow(), rev_after_clear);

        // ``reload_configured`` atomically marks configured, clears
        // ``cached_if_present`` (``None``), and bumps revision so open compact
        // windows re-probe immediately.
        runner.reload_configured();
        assert!(runner.has_configured());
        assert_eq!(runner.cached_if_present(), None);
        assert!(rev_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();

        // Next fresh sweep starts with clean history (length 1, not 2).
        let fresh = runner.run_targets(targets, Duration::from_secs(5)).await;
        assert_eq!(fresh.probes.len(), 1);
        assert!(fresh.probes[0].ok);
        assert_eq!(fresh.probes[0].history_ms.len(), 1);

        server.abort();
    }

    #[tokio::test]
    async fn custom_expected_status_evaluates_codes_skips_405_fallback_and_keys_cache() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let get_hits = Arc::new(AtomicUsize::new(0));
        let get_hits_srv = get_hits.clone();

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("HEAD");
                let path = parts.next().unwrap_or("/");
                if method == "GET" {
                    get_hits_srv.fetch_add(1, Ordering::Relaxed);
                }
                let status_line = match (method, path) {
                    (_, "/204") => "204 No Content",
                    (_, "/401") => "401 Unauthorized",
                    ("HEAD", "/405") => "405 Method Not Allowed",
                    ("GET", "/405") => "200 OK",
                    _ => "200 OK",
                };
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let runner = ProbeRunner::with_ttl(
            crate::server::probes_client().unwrap(),
            Duration::from_secs(30),
        );
        let url_204 = format!("http://127.0.0.1:{port}/204");
        let url_401 = format!("http://127.0.0.1:{port}/401");
        let url_405 = format!("http://127.0.0.1:{port}/405");

        // 1. Custom 204, 401, and 405 expectations succeed; 405 does NOT fall back to GET.
        let targets = vec![
            Probe {
                name: "NoContent".into(),
                url: url_204.clone(),
                expected_status: Some("204".into()),
            },
            Probe {
                name: "Protected".into(),
                url: url_401.clone(),
                expected_status: Some("200-299, 401".into()),
            },
            Probe {
                name: "MethodOnly".into(),
                url: url_405.clone(),
                expected_status: Some("405".into()),
            },
        ];
        let res = runner.run_targets(targets, Duration::from_secs(5)).await;
        assert_eq!(res.probes.len(), 3);
        assert!(res.probes[0].ok);
        assert_eq!(res.probes[0].status_code, Some(204));
        assert_eq!(res.probes[0].expected_status.as_deref(), Some("204"));
        assert_eq!(res.probes[0].error, None);

        assert!(res.probes[1].ok);
        assert_eq!(res.probes[1].status_code, Some(401));
        assert_eq!(
            res.probes[1].expected_status.as_deref(),
            Some("200-299, 401")
        );

        assert!(res.probes[2].ok);
        assert_eq!(res.probes[2].status_code, Some(405));
        assert_eq!(get_hits.load(Ordering::Relaxed), 0);

        // 2. Changing expected_status on the same URL misses cache immediately and
        // reports mismatch error ("expected 200") when 204 is returned.
        let strict = vec![Probe {
            name: "NoContent".into(),
            url: url_204.clone(),
            expected_status: Some("200".into()),
        }];
        let mismatch = runner.run_targets(strict, Duration::from_secs(5)).await;
        assert!(!mismatch.probes[0].ok);
        assert_eq!(mismatch.probes[0].status_code, Some(204));
        assert_eq!(mismatch.probes[0].expected_status.as_deref(), Some("200"));
        assert_eq!(mismatch.probes[0].error.as_deref(), Some("expected 200"));

        // 3. Default expectation (None) on /405 still falls back HEAD -> GET -> 200
        // and omits ``expected_status`` from the wire JSON.
        let default_405 = vec![Probe {
            name: "Fallback".into(),
            url: url_405,
            expected_status: None,
        }];
        let fb = runner
            .run_targets(default_405, Duration::from_secs(5))
            .await;
        assert!(fb.probes[0].ok);
        assert_eq!(fb.probes[0].status_code, Some(200));
        assert_eq!(fb.probes[0].expected_status, None);
        assert_eq!(get_hits.load(Ordering::Relaxed), 1);
        let wire = serde_json::to_string(&fb.probes[0]).unwrap();
        assert!(!wire.contains("expected_status"));

        // 4. Hand-edited invalid expected_status falls back safely to 200..=399,
        // omits expected_status on ProbeResult, and does not emit "expected <bad>".
        let hand_edited_invalid = vec![
            Probe {
                name: "InvalidOk".into(),
                url: url_204.clone(),
                expected_status: Some("999".into()),
            },
            Probe {
                name: "InvalidFail".into(),
                url: url_401,
                expected_status: Some("300-200".into()),
            },
        ];
        let fallback_res = runner
            .run_targets(hand_edited_invalid, Duration::from_secs(5))
            .await;
        assert!(fallback_res.probes[0].ok);
        assert_eq!(fallback_res.probes[0].status_code, Some(204));
        assert_eq!(fallback_res.probes[0].expected_status, None);
        assert_eq!(fallback_res.probes[0].error, None);
        assert!(!fallback_res.probes[1].ok);
        assert_eq!(fallback_res.probes[1].status_code, Some(401));
        assert_eq!(fallback_res.probes[1].expected_status, None);
        assert_eq!(fallback_res.probes[1].error, None);

        server.abort();
    }
}
