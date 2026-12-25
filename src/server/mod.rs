pub mod auth;
pub mod control;
pub mod http;
pub mod metrics_export;
pub mod probes;
pub mod worker;
pub mod ws;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use arc_swap::ArcSwap;
use axum::Router;
use axum::routing::{any, get, post};
use tokio::sync::watch;
use tower_http::cors::{Any, CorsLayer};

use crate::alerts::AlertEngine;
use crate::history::HistoryStore;
use crate::sampler::{CachedJson, SamplerDemand, SamplerStats};

use self::auth::PublicAuth;
use self::probes::ProbeRunner;
use self::worker::WorkerRegistry;

#[derive(Clone)]
pub struct AppState {
    pub sampler_json: Arc<CachedJson>,
    pub stats: Arc<SamplerStats>,
    pub demand: Arc<SamplerDemand>,
    pub history: Arc<HistoryStore>,
    pub alerts: Arc<AlertEngine>,
    pub probes: Arc<ProbeRunner>,
    pub workers: Arc<WorkerRegistry>,
    /// The cap on open WebSocket sessions. Read at each connection, so
    /// Settings can change it while the server runs.
    pub max_ws: Arc<AtomicUsize>,
    /// Milliseconds between WebSocket frames (the sampler's tick). Read
    /// before each frame for the same reason.
    pub push_interval_ms: Arc<AtomicU64>,
    pub active_ws: Arc<AtomicUsize>,
    /// Flips to ``true`` when the server starts shutting down, so open
    /// WebSocket sessions can send a Close frame instead of being dropped.
    pub closing: watch::Receiver<bool>,
    /// Incremented whenever the public server's ``api_token`` is enabled or
    /// rotated so already-open public WebSocket sessions are cleanly closed.
    pub auth_epoch: Option<watch::Receiver<u64>>,
}

/// How long shutdown waits for WebSocket sessions to send their Close
/// frames. Windows gives a console process ~5 s after a close/logoff/
/// shutdown event before killing it, so stay well inside that.
const WS_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// The routes every listener serves: the API and, for anything else, the
/// dashboard.
fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/worker",
            post(http::create_worker).options(http::preflight),
        )
        .route("/system", get(http::system).options(http::preflight))
        .route("/network", get(http::network).options(http::preflight))
        .route("/history", get(http::history).options(http::preflight))
        .route("/events", get(http::events).options(http::preflight))
        .route("/probes", get(http::probes).options(http::preflight))
        .route("/metrics", get(http::metrics).options(http::preflight))
        .route("/connect", get(ws::connect))
}

/// The server other machines and browsers reach. It never has the control
/// API: ``/control`` answers 404 here rather than falling through to the
/// dashboard, so a page can tell at once that it has no Settings. When
/// ``api_token`` is non-empty, ``auth::guard`` gates every API and WebSocket
/// route while leaving static dashboard files and ``/auth*`` accessible.
pub fn router(state: AppState, auth: PublicAuth) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers([axum::http::header::ETAG]);

    let auth_routes = Router::new()
        .route(
            "/auth",
            post(auth::login)
                .delete(auth::logout)
                .options(http::preflight),
        )
        .route("/auth/status", get(auth::status).options(http::preflight))
        .with_state(auth.clone());

    let health_route = Router::new()
        .route("/healthz", get(http::healthz).options(http::preflight))
        .with_state(state.clone());

    let protected_api = routes()
        .route_layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            auth::guard,
        ))
        .with_state(state);

    Router::new()
        .merge(health_route)
        .merge(protected_api)
        .merge(auth_routes)
        .route("/control", any(http::no_control))
        .route("/control/{*rest}", any(http::no_control))
        .fallback(get(http::dashboard))
        .layer(cors)
}

/// The private listener's server, for the full dashboard's window: the
/// same dashboard and API plus the control API, all behind
/// ``control::guard``. No CORS headers, so only
/// pages it served itself can read its answers.
pub fn private_router(state: AppState, control: control::Control) -> Router {
    routes()
        .route("/healthz", get(http::healthz).options(http::preflight))
        .fallback(get(http::dashboard))
        .with_state(state)
        .merge(control::routes(control.clone()))
        .layer(axum::middleware::from_fn_with_state(
            control,
            control::guard,
        ))
}

/// Turns a listen address from the settings file or the command line
/// into a socket address. ``localhost`` is always ``127.0.0.1``, and an
/// IP address is taken as it is. Any other name is looked up on tokio's
/// blocking pool, so a slow answer doesn't hold up the runtime's thread
/// (the WebSocket sessions and the sampler's ticks) while it waits.
pub async fn resolve_addr(host: &str, port: u16) -> anyhow::Result<SocketAddr> {
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut iter = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow::anyhow!("could not resolve {host}: {e}"))?;
    iter.next()
        .ok_or_else(|| anyhow::anyhow!("could not resolve {host}"))
}

/// The address to point a browser at: a wildcard listen address (all
/// interfaces) becomes loopback, which always reaches it.
pub fn browsable(addr: SocketAddr) -> SocketAddr {
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), addr.port())
        }
        _ => addr,
    }
}

/// How many ports ``bind`` tries when it may move to the next free one.
pub const PORT_SEARCH: u16 = 100;

/// Opens the listening socket on ``addr``. With ``search`` (the Windows
/// tray, double-clicked, with no ``--port``), a port that's taken moves it
/// on to the next one, up to ``PORT_SEARCH`` ports, so a second copy or
/// another program on the default port doesn't stop it starting.
pub async fn bind(addr: SocketAddr, search: bool) -> anyhow::Result<tokio::net::TcpListener> {
    let tries = if search { PORT_SEARCH } else { 1 };
    let mut last_error = None;
    for offset in 0..tries {
        let Some(port) = addr.port().checked_add(offset) else {
            break;
        };
        let candidate = SocketAddr::new(addr.ip(), port);
        match tokio::net::TcpListener::bind(candidate).await {
            Ok(listener) => {
                if offset > 0 {
                    tracing::warn!("Port {} is in use, so using {} instead", addr.port(), port);
                }
                return Ok(listener);
            }
            // Windows reports ports it reserves (Hyper-V, WSL) as access
            // denied rather than in use; both mean "try the next one".
            Err(e)
                if search
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                    ) =>
            {
                last_error = Some(e);
            }
            Err(e) => return Err(anyhow::anyhow!("could not listen on {candidate}: {e}")),
        }
    }
    let last = addr.port().saturating_add(tries - 1);
    Err(anyhow::anyhow!(
        "could not find a free port from {} to {last} on {}: {}",
        addr.port(),
        addr.ip(),
        last_error.map_or_else(|| "none left".to_string(), |e| e.to_string())
    ))
}

/// What a listener serves with. The public server and the private one
/// (the full dashboard's window's) share the sampler's output and tick
/// rate, and each has its own count of, and cap on, WebSocket sessions.
pub struct Serve {
    pub sampler_json: Arc<CachedJson>,
    pub stats: Arc<SamplerStats>,
    pub demand: Arc<SamplerDemand>,
    pub history: Arc<HistoryStore>,
    pub alerts: Arc<AlertEngine>,
    pub probes: Arc<ProbeRunner>,
    pub api_token: Arc<ArcSwap<String>>,
    /// Public listener only: bumped when ``api_token`` is set or rotated so
    /// already-open WebSockets disconnect promptly.
    pub auth_epoch: Option<watch::Receiver<u64>>,
    pub push_interval_ms: Arc<AtomicU64>,
    pub max_ws: Arc<AtomicUsize>,
    /// Open WebSocket sessions (dashboards watching live). The caller owns
    /// it so the tray menu and Settings can show it.
    pub active_ws: Arc<AtomicUsize>,
    /// Set for the private listener, which also serves the control API.
    pub control: Option<control::Control>,
}

/// A client for the service checks, to be kept and used again. The
/// timeout is set per request by ``ProbeRunner`` (re-read from settings
/// each call), which overrides any client-level timeout in reqwest.
pub fn probes_client() -> reqwest::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
}

/// Serves on ``listener`` (from ``bind``) until ``shutdown`` resolves.
pub async fn serve<F>(
    listener: tokio::net::TcpListener,
    serve: Serve,
    shutdown: F,
) -> anyhow::Result<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let workers = Arc::new(WorkerRegistry::new());

    let (closing_tx, closing) = watch::channel(false);
    let active_ws = serve.active_ws.clone();
    let state = AppState {
        sampler_json: serve.sampler_json,
        stats: serve.stats,
        demand: serve.demand,
        history: serve.history,
        alerts: serve.alerts,
        probes: serve.probes,
        workers,
        max_ws: serve.max_ws,
        push_interval_ms: serve.push_interval_ms,
        active_ws: serve.active_ws,
        closing,
        auth_epoch: serve.auth_epoch,
    };

    let app = match serve.control {
        Some(control) => private_router(state, control),
        None => router(state, PublicAuth::new(serve.api_token)),
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            let _ = closing_tx.send(true);
        })
        .await?;

    // Upgraded WebSocket connections aren't tracked by axum's graceful
    // shutdown. Give them a moment to send Close (1001 Going Away) so
    // dashboards see a clean disconnect rather than an abnormal one.
    let drained = tokio::time::timeout(WS_DRAIN_TIMEOUT, async {
        while active_ws.load(Ordering::Acquire) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if drained.is_err() {
        tracing::debug!("shutdown: WebSocket sessions did not close in time");
    }
    Ok(())
}

#[cfg(test)]
mod bind_tests {
    use super::{bind, browsable, resolve_addr};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[tokio::test]
    async fn resolves_localhost_and_literals() {
        assert_eq!(
            resolve_addr("localhost", 1).await.unwrap().ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(
            resolve_addr("LOCALHOST", 1).await.unwrap().ip(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(resolve_addr("0.0.0.0", 4500).await.unwrap().port(), 4500);
        assert_eq!(
            resolve_addr("::1", 1).await.unwrap().ip(),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        );
    }

    #[test]
    fn browsable_turns_wildcards_into_loopback() {
        let url = |addr: &str| format!("http://{}", browsable(addr.parse().unwrap()));
        assert_eq!(url("0.0.0.0:4500"), "http://127.0.0.1:4500");
        assert_eq!(url("[::]:4500"), "http://[::1]:4500");
        assert_eq!(url("192.168.1.5:4500"), "http://192.168.1.5:4500");
    }

    #[tokio::test]
    async fn moves_past_a_taken_port_only_when_searching() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = taken.local_addr().unwrap();
        assert!(bind(addr, false).await.is_err());
        let moved = bind(addr, true).await.unwrap();
        assert!(moved.local_addr().unwrap().port() > addr.port());
    }

    #[tokio::test]
    async fn history_route_returns_requested_tail() {
        use super::{Serve, serve};
        use crate::history::HistoryStore;
        use crate::sampler::Sampler;
        use crate::snapshot::{Cpu, Snapshot};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        use tokio::sync::Notify;

        let _ = rustls::crypto::ring::default_provider().install_default();
        let sampler = Sampler::new(
            1.0,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let history = Arc::new(HistoryStore::with_capacity(10));
        let alerts = sampler.alerts();
        for i in 1..=5u64 {
            history.record_at(
                i * 1000,
                &Snapshot {
                    cpu: Cpu {
                        usage: (i * 10) as f64,
                        ..Cpu::default()
                    },
                    ..Snapshot::default()
                },
            );
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(Notify::new());
        let stop_rx = stop.clone();
        let api_token = Arc::new(arc_swap::ArcSwap::from_pointee(String::new()));
        let probes = Arc::new(crate::server::probes::ProbeRunner::new(
            crate::server::probes_client().unwrap(),
        ));
        let task = tokio::spawn(serve(
            listener,
            Serve {
                sampler_json: sampler.json(),
                stats: sampler.stats(),
                demand: sampler.demand(),
                history,
                alerts: alerts.clone(),
                probes,
                api_token: api_token.clone(),
                auth_epoch: None,
                push_interval_ms: Arc::new(AtomicU64::new(1000)),
                max_ws: Arc::new(AtomicUsize::new(8)),
                active_ws: Arc::new(AtomicUsize::new(0)),
                control: None,
            },
            async move { stop_rx.notified().await },
        ));

        let client = reqwest::Client::new();
        let raw = client
            .get(format!("http://127.0.0.1:{port}/history?points=2"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(body["interval_ms"], 1000);
        assert_eq!(body["points"]["ts_ms"], serde_json::json!([4000, 5000]));
        assert_eq!(body["points"]["cpu"], serde_json::json!([40.0, 50.0]));

        // /events starts empty and exposes incidents newest-first once triggered.
        alerts.evaluate_probes_at(
            &[crate::server::probes::ProbeResult {
                name: "API".into(),
                url: "https://api.example".into(),
                ok: false,
                status_code: Some(502),
                latency_ms: 210,
                error: None,
                expected_status: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            }],
            5000,
            5000,
        );
        let ev_raw = client
            .get(format!("http://127.0.0.1:{port}/events?limit=5"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let ev_body: serde_json::Value = serde_json::from_slice(&ev_raw).unwrap();
        assert_eq!(ev_body["active_count"], 1);
        assert_eq!(ev_body["severity"], "critical");
        assert_eq!(ev_body["events"][0]["metric"], "probe");
        assert_eq!(ev_body["events"][0]["target"], "API");

        // /system and /network emit weak ETags from snapshot generation and
        // return 304 Not Modified on matching If-None-Match.
        sampler
            .json()
            .publish_for_test(Arc::new(Snapshot::default()));
        let sys_res = client
            .get(format!("http://127.0.0.1:{port}/system"))
            .send()
            .await
            .unwrap();
        assert_eq!(sys_res.status(), 200);
        let etag = sys_res
            .headers()
            .get(reqwest::header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(etag.starts_with("W/\""), "{etag}");
        let sys_304 = client
            .get(format!("http://127.0.0.1:{port}/system"))
            .header(reqwest::header::IF_NONE_MATCH, &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(sys_304.status(), 304);

        // /metrics renders valid Prometheus exposition on demand.
        let metrics_res = client
            .get(format!("http://127.0.0.1:{port}/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(metrics_res.status(), 200);
        let metrics_text = metrics_res.text().await.unwrap();
        assert!(metrics_text.contains("vigil_cpu_usage_percent "));
        assert!(metrics_text.contains("vigil_alerts_active 1\n"));

        // /healthz returns 503 stale before any tick, 200 ok once healthy,
        // and stays unauthenticated even after api_token is enabled.
        let health_stale = client
            .get(format!("http://127.0.0.1:{port}/healthz"))
            .send()
            .await
            .unwrap();
        assert_eq!(health_stale.status(), 503);
        assert_eq!(health_stale.text().await.unwrap(), r#"{"status":"stale"}"#);

        sampler
            .stats()
            .record_tick_for_test(std::time::Duration::from_millis(2));
        let health_ok = client
            .get(format!("http://127.0.0.1:{port}/healthz"))
            .send()
            .await
            .unwrap();
        assert_eq!(health_ok.status(), 200);
        assert_eq!(health_ok.text().await.unwrap(), r#"{"status":"ok"}"#);

        // Enabling api_token hot-reloads immediately without restarting the server.
        api_token.store(Arc::new("top-secret-42".into()));
        let health_after_token = client
            .get(format!("http://127.0.0.1:{port}/healthz"))
            .send()
            .await
            .unwrap();
        assert_eq!(health_after_token.status(), 200);
        let unauth = client
            .get(format!("http://127.0.0.1:{port}/metrics"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let authed = client
            .get(format!("http://127.0.0.1:{port}/metrics"))
            .bearer_auth("top-secret-42")
            .send()
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);

        let basic_authed = client
            .get(format!("http://127.0.0.1:{port}/system"))
            .basic_auth("prometheus", Some("top-secret-42"))
            .send()
            .await
            .unwrap();
        assert_eq!(basic_authed.status(), 200);

        // POST /auth sets the HttpOnly cookie that unlocks subsequent API calls.
        let login = client
            .post(format!("http://127.0.0.1:{port}/auth"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(r#"{"token":"top-secret-42"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let cookie = login
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let via_cookie = client
            .get(format!("http://127.0.0.1:{port}/system"))
            .header(reqwest::header::COOKIE, cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(via_cookie.status(), 200);

        // DELETE /auth clears the cookie and reports required=true, authenticated=false.
        let logout = client
            .delete(format!("http://127.0.0.1:{port}/auth"))
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), 200);
        let cleared = logout
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cleared.contains("Max-Age=0"), "{cleared}");
        let logout_body: serde_json::Value =
            serde_json::from_slice(&logout.bytes().await.unwrap()).unwrap();
        assert_eq!(
            logout_body,
            serde_json::json!({ "required": true, "authenticated": false })
        );

        stop.notify_one();
        task.await.unwrap().unwrap();
    }
}
