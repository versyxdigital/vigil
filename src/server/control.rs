//! What Settings changes, and the control API that lets a page do it.
//!
//! ``Panel`` is Settings' own way in: what Vigil is doing, and the means
//! to change it. The Settings window (``settings/``) calls it directly,
//! and the full dashboard's window opens that same window when its gear
//! is pressed. The web dashboard's Settings page reaches the same
//! ``Panel`` through the API below, so the two check and save everything
//! alike. The gear leads to that page when the dashboard has the control
//! API but isn't inside a window that can open Settings: in development,
//! with ``VIGIL_CONTROL_PORT`` and ``VIGIL_CONTROL_TOKEN`` set (see
//! "Development" in the README).
//!
//! The API is served only by the private listener (``127.0.0.1``, a port
//! of its own): the full dashboard window's, or the one those two
//! variables ask for. Never by the public server, so nothing on the
//! network can reach it whatever address Vigil listens on. On top of that
//! every request to the private listener, the dashboard's files included,
//! passes ``guard``:
//!
//! - the ``Host`` header must name this listener, which stops a web page
//!   on another site from reaching it through a DNS name it controls;
//! - the caller must hold the token made for this run. The full
//!   dashboard's window gets it in its first address
//!   (``/control/session?token=...``), which swaps it for a cookie the
//!   page's scripts can't read and other sites' requests don't carry
//!   (``HttpOnly``, ``SameSite=Strict``). In development the dev server
//!   sends it as an ``Authorization: Bearer`` header;
//! - a request that changes something and arrives with the cookie must
//!   also come from a page this listener served.
//!
//! | | |
//! |---|---|
//! | ``GET /control/status`` | version, whether the server is up and where, connections, file locations, footprint |
//! | ``GET /control/settings`` | the settings file (the defaults if it is missing or doesn't parse) |
//! | ``PUT /control/settings`` | change some settings (a JSON object of the keys to change) and apply them |
//! | ``POST /control/server/{start,stop,restart}`` | the public server |
//! | ``GET /control/logs?after=N`` | log lines newer than line ``N`` |
//! | ``POST /control/open/{logs,settings,browser}`` | show the log folder, the settings file, or the dashboard in the browser |
//! | ``POST /control/alerts/test`` | send a test notification through desktop and/or webhook sinks |
//! | ``POST /control/alerts/snooze`` | mute alert notifications for ``1..=1440`` minutes (``0`` resumes immediately) |
//! | ``GET /control/update`` | current updater status, release metadata, download progress, and preferences |
//! | ``POST /control/update/check`` | check GitHub Releases for a newer stable version |
//! | ``POST /control/update/download`` | stream and verify ``vigil.exe`` against ``SHA256SUMS.txt`` |
//! | ``POST /control/update/cancel`` | cancel an active update download |
//! | ``POST /control/update/install`` | atomically swap the verified binary, relaunch Vigil, and quit |
//! | ``PUT /control/update/prefs`` | update ``check_on_launch`` or ``skip_version`` preferences |
//! | ``POST /control/update/open-folder`` | open the folder holding a verified staged update |
//! | ``POST /control/quit`` | exit Vigil |

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use super::auth;
use super::http::json_response;
use super::probes::ProbeRunner;
use crate::alerts::{AlertEngine, AlertTestError, TestAlertRequest};
use crate::config;
#[cfg(any(windows, test))]
use crate::diagnostics;
#[cfg(any(windows, test))]
use crate::sampler::CachedJson;
use crate::sampler::{Footprint, SamplerStats};
use crate::supervisor::{Command, Reply, Status};
use crate::updater::{UpdateManager, UpdateSnapshot};

const COOKIE: &str = "vigil_session";

/// What Settings shows and changes, however it is drawn: the supervisor
/// to ask, and where to read what it is doing.
#[derive(Clone)]
pub struct Panel {
    pub commands: UnboundedSender<Command>,
    pub status: watch::Receiver<Status>,
    /// The public server's open WebSocket sessions and their cap.
    pub active_ws: Arc<AtomicUsize>,
    pub max_ws: Arc<AtomicUsize>,
    #[cfg(any(windows, test))]
    pub sampler_json: Arc<CachedJson>,
    pub stats: Arc<SamplerStats>,
    pub alerts: Arc<AlertEngine>,
    pub probes: Arc<ProbeRunner>,
    pub updater: Arc<UpdateManager>,
    pub started: Instant,
}

/// Why something asked of a ``Panel`` wasn't done: a sentence fit to
/// show, and the status the API answers with.
#[derive(Debug)]
pub struct Refusal {
    pub code: StatusCode,
    pub message: String,
}

impl Refusal {
    fn new(code: StatusCode, message: impl Into<String>) -> Refusal {
        Refusal {
            code,
            message: message.into(),
        }
    }
}

/// What the public server can be asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerAction {
    Start,
    Stop,
    Restart,
}

/// What can be shown outside Vigil's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    /// The folder the log file is in.
    Logs,
    /// The settings file, in its usual editor.
    Settings,
    /// The dashboard, in the default browser.
    Browser,
}

impl Panel {
    /// Where things stand: the server, its connections, how long Vigil
    /// has run and where its files are.
    pub fn status(&self) -> StatusBody {
        StatusBody {
            version: env!("CARGO_PKG_VERSION"),
            server: self.status.borrow().clone(),
            connections: Connections {
                active: self.active_ws.load(Ordering::Acquire),
                max: self.max_ws.load(Ordering::Acquire),
            },
            uptime_secs: self.started.elapsed().as_secs(),
            paths: Paths {
                settings: config::settings_file().display().to_string(),
                log: crate::log::log_file_path().display().to_string(),
            },
            log_level_locked: crate::log::env_override(),
            footprint: self.stats.snapshot(),
            alerts_snoozed_until_ms: self.alerts.snoozed_until_ms(),
        }
    }

    /// Sends ``command`` to the supervisor and waits for its answer. Once
    /// the supervisor takes no more commands, because Vigil is shutting
    /// down, the answer is that it is.
    async fn ask(&self, command: impl FnOnce(Reply) -> Command) -> Result<(), String> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| "Vigil is shutting down.".to_string())?;
        answer
            .await
            .unwrap_or_else(|_| Err("Vigil is shutting down.".into()))
    }

    /// Changes the settings named in ``changes`` (a JSON object of the
    /// keys to change), laid over the settings file as it is now. They are
    /// checked, then handed to the supervisor to apply, and the file is
    /// written only once it has taken them. So while the server runs, a
    /// new address or port it can't move to is reported and nothing is
    /// saved. While it is stopped the supervisor only checks that the
    /// address means something, and a port that is taken shows at the
    /// next start.
    pub async fn change(&self, changes: &serde_json::Value) -> Result<Changed, Refusal> {
        self.change_with(changes, config::read_settings, |settings| async move {
            config::save_settings(&settings)
        })
        .await
    }

    async fn change_with<R, S, Fut>(
        &self,
        changes: &serde_json::Value,
        read: R,
        save: S,
    ) -> Result<Changed, Refusal>
    where
        R: FnOnce() -> config::Settings,
        S: FnOnce(config::Settings) -> Fut,
        Fut: std::future::Future<Output = std::io::Result<()>>,
    {
        let previous = read();
        let new = previous
            .clone()
            .merged(changes)
            .map_err(|e| Refusal::new(StatusCode::BAD_REQUEST, e))?;
        new.validate()
            .map_err(|e| Refusal::new(StatusCode::BAD_REQUEST, e))?;
        let probes_changed = previous.probes != new.probes
            || (previous.probe_timeout - new.probe_timeout).abs() > f64::EPSILON;
        self.ask(|reply| Command::Apply {
            settings: Box::new(new.clone()),
            address_set: changes.get("address").is_some(),
            port_set: changes.get("port_number").is_some(),
            reply,
        })
        .await
        .map_err(|e| Refusal::new(StatusCode::CONFLICT, e))?;
        if let Err(e) = save(new.clone()).await {
            let message = format!(
                "The change is in use, but the settings file couldn't be written, \
                 so it won't last past the next start: {e}."
            );
            tracing::error!("{message}");
            return Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, message));
        }
        // Reconcile ``ProbeRunner`` once ``settings.json`` is atomically in
        // place on disk so concurrent ``/probes`` peeks or ``WM_PROBES_REV``
        // wakeups cannot read stale pre-save probe targets or revert
        // ``configured``.
        if probes_changed {
            if new.probes.is_empty() {
                self.probes
                    .clear_empty(super::probes::probe_timeout(new.probe_timeout));
                self.alerts.evaluate_probes_and_dispatch(&[]);
            } else {
                self.probes.reload_configured();
            }
        }
        tracing::info!("Settings saved");
        Ok(Changed {
            settings: new,
            status: self.status(),
        })
    }

    /// Starts, stops or restarts the public server, and says where things
    /// stand afterwards.
    pub async fn server(&self, action: ServerAction) -> Result<StatusBody, Refusal> {
        let result = match action {
            ServerAction::Start => self.ask(|reply| Command::Start(Some(reply))).await,
            ServerAction::Stop => self.ask(|reply| Command::Stop(Some(reply))).await,
            ServerAction::Restart => self.ask(|reply| Command::Restart(Some(reply))).await,
        };
        match result {
            Ok(()) => Ok(self.status()),
            Err(e) => Err(Refusal::new(StatusCode::CONFLICT, e)),
        }
    }

    /// Shows something outside the window: a folder, a file, or the
    /// dashboard in the default browser.
    pub fn open(&self, target: OpenTarget) -> Result<(), Refusal> {
        let what = match target {
            OpenTarget::Logs => crate::log::log_dir().display().to_string(),
            OpenTarget::Settings => config::settings_file().display().to_string(),
            OpenTarget::Browser => self.status.borrow().url.clone().ok_or_else(|| {
                Refusal::new(
                    StatusCode::CONFLICT,
                    "The server is stopped, so there's nothing for a browser to open.",
                )
            })?,
        };
        open_with_system(&what).map_err(|e| {
            Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Couldn't open {what}: {e}."),
            )
        })
    }

    /// Mutes outbound desktop and webhook alert notifications for ``minutes``
    /// (``0`` resumes immediately; maximum 24 hours).
    pub fn snooze_alerts(&self, minutes: u32) -> Result<StatusBody, Refusal> {
        if minutes > crate::alerts::MAX_SNOOZE_MINUTES {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "Snooze duration must be between 0 and {} minutes.",
                    crate::alerts::MAX_SNOOZE_MINUTES
                ),
            ));
        }
        let duration = std::time::Duration::from_secs(u64::from(minutes).saturating_mul(60));
        self.alerts.snooze(duration);
        if minutes == 0 {
            tracing::info!("Alert notifications resumed");
        } else {
            tracing::info!("Alert notifications muted for {minutes} minutes");
        }
        Ok(self.status())
    }

    /// Sends a test alert through the desktop tray and/or webhook channels.
    pub async fn test_alert(&self, request: Option<TestAlertRequest>) -> Result<String, Refusal> {
        self.alerts
            .send_test(request)
            .await
            .map_err(|err| match err {
                AlertTestError::Invalid(message) => Refusal::new(StatusCode::BAD_REQUEST, message),
                AlertTestError::Delivery(message) => Refusal::new(StatusCode::BAD_GATEWAY, message),
            })
    }

    /// Builds a privacy-safe Markdown diagnostics summary from the sampler's
    /// latest snapshot, Vigil's footprint, cached probes, and recent incidents.
    #[cfg(any(windows, test))]
    pub fn diagnostics_markdown(&self) -> String {
        let snapshot = self.sampler_json.latest_snapshot();
        let footprint = self.stats.snapshot();
        let probes = self.probes.cached();
        let incidents = self.alerts.response(10).events;
        diagnostics::build_markdown(
            &snapshot,
            &footprint,
            &probes,
            &incidents,
            env!("CARGO_PKG_VERSION"),
        )
    }

    /// Current self-updater status, release metadata, download progress, and
    /// preferences.
    pub fn update_status(&self) -> UpdateSnapshot {
        self.updater.snapshot()
    }

    /// Checks GitHub Releases for a newer stable release.
    pub async fn check_updates(&self, manual: bool) -> UpdateSnapshot {
        self.updater.check(manual).await
    }

    /// Starts streaming and SHA-256 verifying the currently available release.
    pub fn start_update_download(&self) -> Result<UpdateSnapshot, Refusal> {
        self.updater
            .start_download()
            .map_err(|msg| Refusal::new(StatusCode::CONFLICT, msg))
    }

    /// Cancels an active update download.
    pub fn cancel_update_download(&self) -> UpdateSnapshot {
        self.updater.cancel_download()
    }

    /// Applies the verified staged binary, relaunches Vigil, and shuts this
    /// process down gracefully.
    pub async fn install_update(&self) -> Result<UpdateSnapshot, Refusal> {
        self.updater
            .install_and_restart(&self.commands)
            .await
            .map_err(|msg| Refusal::new(StatusCode::CONFLICT, msg))
    }

    /// Persists update preferences (``check_on_launch`` and/or skipped version).
    pub fn set_update_prefs(
        &self,
        check_on_launch: Option<bool>,
        skip_version: Option<Option<String>>,
    ) -> UpdateSnapshot {
        self.updater.update_prefs(check_on_launch, skip_version)
    }

    /// Opens the folder containing the verified staged update in the OS file
    /// manager (useful when the install directory is read-only or a Cargo
    /// checkout).
    pub fn open_update_folder(&self) -> Result<(), Refusal> {
        let dir = self.updater.staged_folder().ok_or_else(|| {
            Refusal::new(
                StatusCode::CONFLICT,
                "No downloaded update folder is available yet.",
            )
        })?;
        let what = dir.display().to_string();
        open_with_system(&what).map_err(|e| {
            Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Couldn't open {what}: {e}."),
            )
        })
    }

    /// Stops everything and exits.
    pub fn quit(&self) {
        let _ = self.commands.send(Command::Quit);
    }
}

#[derive(Clone)]
pub struct Control {
    /// The secret for this run. Only the full dashboard's window is given
    /// it (or, in development, whoever set ``VIGIL_CONTROL_TOKEN``).
    pub token: Arc<str>,
    /// The private listener's port, for checking ``Host`` and ``Origin``.
    pub port: u16,
    pub panel: Panel,
}

impl Control {
    /// The names this listener answers to, as a ``Host`` header has them.
    fn hosts(&self) -> [String; 3] {
        [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
            format!("[::1]:{}", self.port),
        ]
    }

    fn host_allowed(&self, headers: &HeaderMap) -> bool {
        header_str(headers, header::HOST)
            .is_some_and(|host| self.hosts().iter().any(|h| h.eq_ignore_ascii_case(host)))
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        origin
            .strip_prefix("http://")
            .is_some_and(|host| self.hosts().iter().any(|h| h.eq_ignore_ascii_case(host)))
    }

    /// Compares in constant time, so how long a wrong guess takes says
    /// nothing about how much of it was right.
    fn token_matches(&self, candidate: &str) -> bool {
        auth::constant_time_eq(&self.token, candidate)
    }
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    header_str(headers, header::AUTHORIZATION)?.strip_prefix("Bearer ")
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    header_str(headers, header::COOKIE)?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(name, value)| (name == COOKIE).then_some(value))
}

/// Lets a request through to the private listener only when it comes
/// from the full dashboard's window, or a caller holding the token (see
/// the module docs).
pub async fn guard(State(control): State<Control>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if !control.host_allowed(headers) {
        return refuse(StatusCode::FORBIDDEN, "This address isn't served here.");
    }
    // The way in: it checks the token itself.
    if request.uri().path() == "/control/session" {
        return next.run(request).await;
    }
    let by_header = bearer(headers).is_some_and(|t| control.token_matches(t));
    let by_cookie = session_cookie(headers).is_some_and(|t| control.token_matches(t));
    if !(by_header || by_cookie) {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "This page belongs to Vigil's full dashboard window. Open it from \
             the Full dashboard item in Vigil's tray menu.",
        );
    }
    // A cookie travels with any request the browser makes, so a request
    // that changes something must also come from one of our own pages. A
    // header can only have been set by a caller that knows the token.
    let changes = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if changes && !by_header {
        let own = header_str(headers, header::ORIGIN).is_none_or(|o| control.origin_allowed(o));
        if !own {
            return refuse(
                StatusCode::FORBIDDEN,
                "That request came from another site.",
            );
        }
    }
    next.run(request).await
}

pub fn routes(control: Control) -> Router {
    Router::new()
        .route("/control/session", get(session))
        .route("/control/status", get(status))
        .route("/control/settings", get(settings).put(change_settings))
        .route("/control/server/{action}", post(server_action))
        .route("/control/logs", get(logs))
        .route("/control/open/{target}", post(open))
        .route("/control/alerts/test", post(test_alert))
        .route("/control/alerts/snooze", post(snooze_alerts))
        .route("/control/update", get(update_status))
        .route("/control/update/check", post(update_check))
        .route("/control/update/download", post(update_download))
        .route("/control/update/cancel", post(update_cancel))
        .route("/control/update/install", post(update_install))
        .route("/control/update/prefs", axum::routing::put(update_prefs))
        .route("/control/update/open-folder", post(update_open_folder))
        .route("/control/quit", post(quit))
        .with_state(control)
}

#[derive(Serialize)]
struct Failure<'a> {
    error: &'a str,
}

fn refuse(code: StatusCode, message: &str) -> Response {
    let mut response = json_response(&Failure { error: message });
    *response.status_mut() = code;
    response
}

#[derive(Deserialize)]
struct SessionQuery {
    token: String,
    next: Option<String>,
}

/// Swaps the token in the full dashboard window's first address for the
/// session cookie and sends the window on to the dashboard, or to the
/// Settings page with ``next=settings``.
async fn session(State(control): State<Control>, Query(query): Query<SessionQuery>) -> Response {
    if !control.token_matches(&query.token) {
        return refuse(StatusCode::UNAUTHORIZED, "That link has expired.");
    }
    let location = match query.next.as_deref() {
        Some("settings") => "/settings",
        _ => "/",
    };
    let cookie = format!(
        "{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
        control.token
    );
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(header::LOCATION, HeaderValue::from_static(location));
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        headers.insert(header::SET_COOKIE, cookie);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(Clone, Debug, Serialize)]
pub struct Connections {
    pub active: usize,
    pub max: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Paths {
    pub settings: String,
    pub log: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct StatusBody {
    pub version: &'static str,
    #[serde(flatten)]
    pub server: Status,
    pub connections: Connections,
    /// Seconds since Vigil started.
    pub uptime_secs: u64,
    pub paths: Paths,
    /// ``RUST_LOG`` is set, so the log level in the settings has no effect.
    pub log_level_locked: bool,
    /// Vigil's own sampler tick duration and process memory/CPU footprint.
    pub footprint: Footprint,
    /// Wall-clock Unix ms until outbound alert notifications are muted, when
    /// snooze is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alerts_snoozed_until_ms: Option<u64>,
}

fn refused(refusal: &Refusal) -> Response {
    refuse(refusal.code, &refusal.message)
}

async fn status(State(control): State<Control>) -> Response {
    json_response(&control.panel.status())
}

/// The settings file as it is now, read off the runtime thread and
/// without writing anything (see ``config::peek_settings``).
async fn settings() -> Response {
    json_response(&config::peek_settings_off_thread().await)
}

/// The settings as they are after a change, and where things stand.
#[derive(Clone, Debug, Serialize)]
pub struct Changed {
    pub settings: config::Settings,
    pub status: StatusBody,
}

async fn change_settings(
    State(control): State<Control>,
    Json(changes): Json<serde_json::Value>,
) -> Response {
    match control.panel.change(&changes).await {
        Ok(changed) => json_response(&changed),
        Err(refusal) => refused(&refusal),
    }
}

async fn server_action(State(control): State<Control>, Path(action): Path<String>) -> Response {
    let action = match action.as_str() {
        "start" => ServerAction::Start,
        "stop" => ServerAction::Stop,
        "restart" => ServerAction::Restart,
        _ => return refuse(StatusCode::NOT_FOUND, "There's no such action."),
    };
    match control.panel.server(action).await {
        Ok(status) => json_response(&status),
        Err(refusal) => refused(&refusal),
    }
}

#[derive(Deserialize)]
struct LogsQuery {
    after: Option<u64>,
}

#[derive(Serialize)]
struct Logs {
    lines: Vec<crate::log::Line>,
    /// The newest line's number: pass it as ``after`` next time.
    newest: u64,
}

async fn logs(Query(query): Query<LogsQuery>) -> Response {
    let (lines, newest) = crate::log::lines_after(query.after.unwrap_or(0));
    json_response(&Logs { lines, newest })
}

async fn open(State(control): State<Control>, Path(target): Path<String>) -> Response {
    let target = match target.as_str() {
        "logs" => OpenTarget::Logs,
        "settings" => OpenTarget::Settings,
        "browser" => OpenTarget::Browser,
        _ => {
            return refuse(
                StatusCode::NOT_FOUND,
                "There's nothing by that name to open.",
            );
        }
    };
    match control.panel.open(target) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refused(&refusal),
    }
}

/// Opens a path or web address with whatever the system uses for it.
fn open_with_system(what: &str) -> std::io::Result<()> {
    // Explorer opens folders, files (in their usual program) and web
    // addresses (in the default browser) alike.
    #[cfg(windows)]
    let program = "explorer.exe";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(what)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

#[derive(Deserialize)]
struct SnoozeAlertsBody {
    minutes: u32,
}

async fn snooze_alerts(
    State(control): State<Control>,
    Json(body): Json<SnoozeAlertsBody>,
) -> Response {
    match control.panel.snooze_alerts(body.minutes) {
        Ok(status) => json_response(&status),
        Err(refusal) => refused(&refusal),
    }
}

#[derive(Serialize)]
struct TestAlertResponse {
    message: String,
}

async fn test_alert(State(control): State<Control>, body: Bytes) -> Response {
    let request = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<TestAlertRequest>(&body) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                return refuse(
                    StatusCode::BAD_REQUEST,
                    &format!("That test request isn't valid: {e}"),
                );
            }
        }
    };
    match control.panel.test_alert(request).await {
        Ok(message) => json_response(&TestAlertResponse { message }),
        Err(refusal) => refused(&refusal),
    }
}

fn deserialize_double_option<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(de).map(Some)
}

#[derive(Deserialize)]
struct UpdatePrefsBody {
    #[serde(default)]
    check_on_launch: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    skip_version: Option<Option<String>>,
}

async fn update_status(State(control): State<Control>) -> Response {
    json_response(&control.panel.update_status())
}

async fn update_check(State(control): State<Control>) -> Response {
    json_response(&control.panel.check_updates(true).await)
}

async fn update_download(State(control): State<Control>) -> Response {
    match control.panel.start_update_download() {
        Ok(snapshot) => json_response(&snapshot),
        Err(refusal) => refused(&refusal),
    }
}

async fn update_cancel(State(control): State<Control>) -> Response {
    json_response(&control.panel.cancel_update_download())
}

async fn update_install(State(control): State<Control>) -> Response {
    match control.panel.install_update().await {
        Ok(snapshot) => json_response(&snapshot),
        Err(refusal) => refused(&refusal),
    }
}

async fn update_prefs(
    State(control): State<Control>,
    Json(body): Json<UpdatePrefsBody>,
) -> Response {
    json_response(
        &control
            .panel
            .set_update_prefs(body.check_on_launch, body.skip_version),
    )
}

async fn update_open_folder(State(control): State<Control>) -> Response {
    match control.panel.open_update_folder() {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refused(&refusal),
    }
}

async fn quit(State(control): State<Control>) -> Response {
    control.panel.quit();
    StatusCode::ACCEPTED.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn control() -> Control {
        let (commands, _) = mpsc::unbounded_channel();
        let (_, status) = watch::channel(Status::default());
        Control {
            token: "secret-token".into(),
            port: 5123,
            panel: Panel {
                commands,
                status,
                active_ws: Arc::new(AtomicUsize::new(0)),
                max_ws: Arc::new(AtomicUsize::new(20)),
                sampler_json: Arc::new(CachedJson::default()),
                stats: Arc::new(SamplerStats::default()),
                alerts: Arc::new(AlertEngine::new(
                    Default::default(),
                    Default::default(),
                    Default::default(),
                )),
                probes: Arc::new(ProbeRunner::new(
                    crate::server::probes_client().expect("probes client"),
                )),
                updater: UpdateManager::for_tests(),
                started: Instant::now(),
            },
        }
    }

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
            .collect()
    }

    #[test]
    fn only_this_listeners_names_are_hosts() {
        let c = control();
        assert!(c.host_allowed(&headers(&[(header::HOST, "127.0.0.1:5123")])));
        assert!(c.host_allowed(&headers(&[(header::HOST, "LOCALHOST:5123")])));
        assert!(!c.host_allowed(&headers(&[(header::HOST, "127.0.0.1:4500")])));
        assert!(!c.host_allowed(&headers(&[(header::HOST, "evil.example:5123")])));
        assert!(!c.host_allowed(&HeaderMap::new()));
    }

    #[test]
    fn origins_must_be_our_own_pages() {
        let c = control();
        assert!(c.origin_allowed("http://127.0.0.1:5123"));
        assert!(!c.origin_allowed("https://127.0.0.1:5123"));
        assert!(!c.origin_allowed("http://example.com"));
        assert!(!c.origin_allowed("null"));
    }

    #[test]
    fn tokens_match_exactly() {
        let c = control();
        assert!(c.token_matches("secret-token"));
        assert!(!c.token_matches("secret-tokem"));
        assert!(!c.token_matches("secret"));
        assert!(!c.token_matches(""));
    }

    #[test]
    fn finds_the_session_cookie_among_others() {
        let h = headers(&[(header::COOKIE, "theme=dark; vigil_session=abc; x=1")]);
        assert_eq!(session_cookie(&h), Some("abc"));
        let h = headers(&[(header::COOKIE, "theme=dark")]);
        assert_eq!(session_cookie(&h), None);
        let h = headers(&[(header::AUTHORIZATION, "Bearer abc")]);
        assert_eq!(bearer(&h), Some("abc"));
    }

    #[test]
    fn diagnostics_markdown_renders_from_panel() {
        let report = control().panel.diagnostics_markdown();
        assert!(report.starts_with(&format!(
            "# Vigil Diagnostics Report (v{})",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(report.contains("## System"));
        assert!(report.contains("## Hardware"));
    }

    #[test]
    fn update_prefs_round_trip_through_panel() {
        let c = control();
        let initial = c.panel.update_status();
        assert!(initial.check_on_launch);
        assert_eq!(initial.skipped_version, None);

        let updated = c
            .panel
            .set_update_prefs(Some(false), Some(Some("v2.0.0".into())));
        assert!(!updated.check_on_launch);
        assert_eq!(updated.skipped_version.as_deref(), Some("2.0.0"));

        let cleared = c.panel.set_update_prefs(Some(true), Some(None));
        assert!(cleared.check_on_launch);
        assert_eq!(cleared.skipped_version, None);

        // Absent field vs explicit JSON null must distinguish "leave alone" from "clear".
        let omitted: UpdatePrefsBody =
            serde_json::from_str(r#"{"check_on_launch":false}"#).unwrap();
        assert_eq!(omitted.check_on_launch, Some(false));
        assert_eq!(omitted.skip_version, None);
        let cleared_json: UpdatePrefsBody =
            serde_json::from_str(r#"{"skip_version":null}"#).unwrap();
        assert_eq!(cleared_json.skip_version, Some(None));
        let set_json: UpdatePrefsBody =
            serde_json::from_str(r#"{"skip_version":"1.3.0"}"#).unwrap();
        assert_eq!(set_json.skip_version, Some(Some("1.3.0".to_string())));
    }

    #[test]
    fn snooze_alerts_sets_clears_and_rejects_excessive_duration() {
        let c = control();
        assert_eq!(c.panel.status().alerts_snoozed_until_ms, None);

        let muted = c.panel.snooze_alerts(30).expect("30 min snooze");
        assert!(muted.alerts_snoozed_until_ms.is_some());

        let resumed = c.panel.snooze_alerts(0).expect("resume snooze");
        assert_eq!(resumed.alerts_snoozed_until_ms, None);

        let err = c.panel.snooze_alerts(2000).unwrap_err();
        assert_eq!(err.code, StatusCode::BAD_REQUEST);
    }

    async fn spawn_private_server() -> (
        u16,
        Control,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::AtomicU64;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let sampler = crate::sampler::Sampler::new(
            1.0,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let alerts = sampler.alerts();
        let probes = Arc::new(ProbeRunner::new(
            crate::server::probes_client().expect("probes client"),
        ));
        let (commands, _) = mpsc::unbounded_channel();
        let (_, status) = watch::channel(Status::default());
        let control = Control {
            token: "secret-token".into(),
            port,
            panel: Panel {
                commands,
                status,
                active_ws: Arc::new(AtomicUsize::new(0)),
                max_ws: Arc::new(AtomicUsize::new(20)),
                sampler_json: sampler.json(),
                stats: sampler.stats(),
                alerts: alerts.clone(),
                probes: probes.clone(),
                updater: UpdateManager::for_tests(),
                started: Instant::now(),
            },
        };
        let (_, closing) = watch::channel(false);
        let state = crate::server::AppState {
            sampler_json: sampler.json(),
            stats: sampler.stats(),
            demand: sampler.demand(),
            history: Arc::new(crate::history::HistoryStore::with_capacity(8)),
            alerts,
            probes,
            workers: Arc::new(crate::server::worker::WorkerRegistry::new()),
            max_ws: Arc::new(AtomicUsize::new(8)),
            push_interval_ms: Arc::new(AtomicU64::new(1000)),
            active_ws: Arc::new(AtomicUsize::new(0)),
            closing,
            auth_epoch: None,
        };
        let app = crate::server::private_router(state, control.clone());
        let stop = Arc::new(tokio::sync::Notify::new());
        let stop_rx = stop.clone();
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move { stop_rx.notified().await })
                .await
                .unwrap();
        });
        (port, control, stop, task)
    }

    async fn raw_http(port: u16, raw_request: &str) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(raw_request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            stream.read_to_end(&mut buf),
        )
        .await
        .expect("timed out reading raw HTTP response")
        .unwrap();
        let text = String::from_utf8_lossy(&buf).into_owned();
        let status = text
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("HTTP status code");
        (status, text)
    }

    #[tokio::test]
    async fn guard_middleware_rejects_disallowed_or_missing_host() {
        let (port, _control, stop, task) = spawn_private_server().await;

        // HTTP/1.0 without Host passes hyper straight to ``control::guard``,
        // verifying the middleware's missing-Host rejection directly.
        let (status, body) = raw_http(port, "GET /control/status HTTP/1.0\r\n\r\n").await;
        assert_eq!(status, 403);
        assert!(body.contains("This address isn't served here."), "{body}");

        let (status, body) = raw_http(
            port,
            &format!(
                "GET /control/status HTTP/1.1\r\nHost: evil.example:{port}\r\n\
                 Authorization: Bearer secret-token\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);
        assert!(body.contains("This address isn't served here."), "{body}");

        // Disallowed Host is also rejected on /control/session before the handler runs.
        let (status, body) = raw_http(
            port,
            &format!(
                "GET /control/session?token=secret-token HTTP/1.1\r\n\
                 Host: evil.example:{port}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);
        assert!(body.contains("This address isn't served here."), "{body}");

        let wrong_port = port.wrapping_add(1).max(1);
        let (status, body) = raw_http(
            port,
            &format!(
                "GET /control/status HTTP/1.1\r\nHost: 127.0.0.1:{wrong_port}\r\n\
                 Authorization: Bearer secret-token\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(status, 403);
        assert!(body.contains("This address isn't served here."), "{body}");

        // Valid Hosts (case-insensitive localhost and IPv6 loopback) pass the
        // Host check and reach token validation (401 without credentials).
        for host in [format!("LOCALHOST:{port}"), format!("[::1]:{port}")] {
            let (status, _) = raw_http(
                port,
                &format!(
                    "GET /control/status HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
                ),
            )
            .await;
            assert_eq!(status, 401, "expected 401 for allowed Host {host}");
        }

        stop.notify_one();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn guard_middleware_session_endpoint_exchanges_token_for_cookie() {
        let (port, _control, stop, task) = spawn_private_server().await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        // /control/session bypasses guard's token gate and validates the query token itself.
        let bad = client
            .get(format!(
                "http://127.0.0.1:{port}/control/session?token=wrong"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 401);
        assert!(bad.headers().get(reqwest::header::SET_COOKIE).is_none());
        let bad_body: serde_json::Value =
            serde_json::from_slice(&bad.bytes().await.unwrap()).unwrap();
        assert_eq!(bad_body["error"], "That link has expired.");

        // Valid token redirects to / with an HttpOnly SameSite=Strict session cookie.
        let root = client
            .get(format!(
                "http://127.0.0.1:{port}/control/session?token=secret-token"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(root.status(), 303);
        assert_eq!(root.headers().get(reqwest::header::LOCATION).unwrap(), "/");
        assert_eq!(
            root.headers().get(reqwest::header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let set_cookie = root
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            set_cookie.starts_with("vigil_session=secret-token;"),
            "{set_cookie}"
        );
        assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
        assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");

        // Round-tripping the issued Set-Cookie pair unlocks /control/status.
        let cookie_pair = set_cookie.split(';').next().unwrap();
        let status = client
            .get(format!("http://127.0.0.1:{port}/control/status"))
            .header(reqwest::header::COOKIE, cookie_pair)
            .send()
            .await
            .unwrap();
        assert_eq!(status.status(), 200);

        // next=settings redirects to /settings; arbitrary/external next falls back to /.
        let settings = client
            .get(format!(
                "http://127.0.0.1:{port}/control/session?token=secret-token&next=settings"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(settings.status(), 303);
        assert_eq!(
            settings.headers().get(reqwest::header::LOCATION).unwrap(),
            "/settings"
        );

        let external = client
            .get(format!(
                "http://127.0.0.1:{port}/control/session?token=secret-token&next=http://evil.example"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(external.status(), 303);
        assert_eq!(
            external.headers().get(reqwest::header::LOCATION).unwrap(),
            "/"
        );

        stop.notify_one();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn guard_middleware_enforces_token_and_csrf_origin_rules() {
        let (port, control, stop, task) = spawn_private_server().await;
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}");

        // Unauthenticated requests to both control and dashboard routes are refused with 401.
        assert_eq!(
            client
                .get(format!("{base}/control/status"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            client
                .get(format!("{base}/"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            client
                .get(format!("{base}/control/status"))
                .bearer_auth("wrong-token")
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            client
                .get(format!("{base}/control/status"))
                .header(reqwest::header::COOKIE, "vigil_session=wrong-token")
                .send()
                .await
                .unwrap()
                .status(),
            401
        );

        // Bearer header authorises GET and mutating POST even when Origin is foreign.
        let status_res = client
            .get(format!("{base}/control/status"))
            .bearer_auth("secret-token")
            .send()
            .await
            .unwrap();
        assert_eq!(status_res.status(), 200);
        let body: serde_json::Value =
            serde_json::from_slice(&status_res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

        let bearer_post = client
            .post(format!("{base}/control/alerts/snooze"))
            .bearer_auth("secret-token")
            .header(reqwest::header::ORIGIN, "http://evil.example")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(r#"{"minutes":15}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(bearer_post.status(), 200);
        assert!(control.panel.status().alerts_snoozed_until_ms.is_some());

        // Cookie auth authorises safe methods (GET, OPTIONS) even with foreign Origin.
        let cookie_get = client
            .get(format!("{base}/control/status"))
            .header(reqwest::header::COOKIE, "vigil_session=secret-token")
            .header(reqwest::header::ORIGIN, "http://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(cookie_get.status(), 200);

        let cookie_options = client
            .request(reqwest::Method::OPTIONS, format!("{base}/system"))
            .header(reqwest::header::COOKIE, "vigil_session=secret-token")
            .header(reqwest::header::ORIGIN, "http://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(cookie_options.status(), 204);

        // Cookie auth on mutating POST/PUT rejects foreign or "null" Origin (403)
        // without mutating state.
        for bad_origin in ["http://evil.example", "null"] {
            let cross_site = client
                .post(format!("{base}/control/alerts/snooze"))
                .header(reqwest::header::COOKIE, "vigil_session=secret-token")
                .header(reqwest::header::ORIGIN, bad_origin)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(r#"{"minutes":0}"#)
                .send()
                .await
                .unwrap();
            assert_eq!(cross_site.status(), 403, "origin={bad_origin}");
            let err_body: serde_json::Value =
                serde_json::from_slice(&cross_site.bytes().await.unwrap()).unwrap();
            assert_eq!(err_body["error"], "That request came from another site.");
        }
        assert!(
            control.panel.status().alerts_snoozed_until_ms.is_some(),
            "rejected cross-site request must not clear snooze"
        );

        let cross_site_put = client
            .put(format!("{base}/control/settings"))
            .header(reqwest::header::COOKIE, "vigil_session=secret-token")
            .header(reqwest::header::ORIGIN, "http://evil.example")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(r#"{}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(cross_site_put.status(), 403);

        // Cookie auth on mutating POST succeeds with matching Origin (IPv4 or IPv6
        // loopback) or omitted Origin.
        for allowed_origin in [base.clone(), format!("http://[::1]:{port}")] {
            let same_origin = client
                .post(format!("{base}/control/alerts/snooze"))
                .header(reqwest::header::COOKIE, "vigil_session=secret-token")
                .header(reqwest::header::ORIGIN, &allowed_origin)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(r#"{"minutes":0}"#)
                .send()
                .await
                .unwrap();
            assert_eq!(same_origin.status(), 200, "origin={allowed_origin}");
            assert_eq!(control.panel.status().alerts_snoozed_until_ms, None);
        }

        let no_origin = client
            .post(format!("{base}/control/alerts/snooze"))
            .header(reqwest::header::COOKIE, "vigil_session=secret-token")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(r#"{"minutes":30}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(no_origin.status(), 200);
        assert!(control.panel.status().alerts_snoozed_until_ms.is_some());

        stop.notify_one();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn panel_change_reconciles_probes_only_after_settings_are_saved() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::oneshot;

        let _ = rustls::crypto::ring::default_provider().install_default();
        let active_ws = Arc::new(AtomicUsize::new(0));
        let initial = config::Settings::default();
        let mut supervisor = crate::supervisor::Supervisor::new(
            initial.clone(),
            None,
            None,
            false,
            active_ws.clone(),
        );
        let probes = supervisor.probes();
        let alerts = supervisor.sampler_alerts();
        let (commands, mut requests) = mpsc::unbounded_channel();
        let panel = Panel {
            commands,
            status: supervisor.status(),
            active_ws,
            max_ws: supervisor.max_ws(),
            sampler_json: supervisor.sampler_json(),
            stats: supervisor.sampler_stats(),
            alerts: alerts.clone(),
            probes: probes.clone(),
            updater: UpdateManager::for_tests(),
            started: Instant::now(),
        };
        let sup_task = tokio::spawn(async move {
            let _ = supervisor
                .run(&mut requests, std::future::pending::<()>())
                .await;
        });

        let mut rev_rx = probes.subscribe_revision();
        assert!(!probes.has_configured());

        // 1. Adding probes ([] -> [API]): ``revision_tx`` must not fire during
        // ``Command::Apply`` before ``save`` completes, and even if a racing
        // pre-save peek flipped ``configured`` to false and cached ``[]`` in
        // that window, post-save reconciliation restores configured, clears
        // the stale cache, and bumps ``revision_tx`` once saved.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api_url = format!("http://127.0.0.1:{port}/health");
        let add_patch = serde_json::json!({
            "probes": [{ "name": "API", "url": api_url }]
        });
        let saw_no_premature_rev = Arc::new(AtomicBool::new(false));
        let saw_clone = saw_no_premature_rev.clone();
        let probes_in_save = probes.clone();
        let rev_before_add = *rev_rx.borrow();
        let added = panel
            .change_with(
                &add_patch,
                || initial.clone(),
                move |_saved| async move {
                    saw_clone.store(
                        *probes_in_save.subscribe_revision().borrow() == rev_before_add,
                        Ordering::Release,
                    );
                    // Simulate a racing pre-save ``/probes`` reading old ``[]``.
                    probes_in_save.clear_empty(Duration::from_secs(5));
                    Ok(())
                },
            )
            .await
            .unwrap();
        assert!(saw_no_premature_rev.load(Ordering::Acquire));
        assert!(probes.has_configured());
        assert_eq!(probes.cached_if_present(), None);
        assert!(rev_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();

        // 2. Removing all probes ([API] -> []): even if a concurrent pre-save
        // ``/probes`` sweep starts against old ``[API]`` right between
        // ``Command::Apply`` and ``save`` completing, post-save ``clear_empty``
        // advances ``generation`` so the in-flight sweep discards its stale
        // result and cannot repopulate cache, history, or probe alerts.
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut accepted_tx = Some(accepted_tx);
            let mut release_rx = Some(release_rx);
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 256];
                let _ = sock.read(&mut buf).await;
                if let Some(tx) = accepted_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = release_rx.take() {
                    let _ = rx.await;
                }
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });

        let saved_with_api = added.settings.clone();
        let stale_targets = saved_with_api.probes.clone();
        let probes_for_race = probes.clone();
        let race_handle = Arc::new(std::sync::Mutex::new(None));
        let race_slot = race_handle.clone();
        let remove_patch = serde_json::json!({ "probes": [] });

        panel
            .change_with(
                &remove_patch,
                || saved_with_api.clone(),
                move |_saved| async move {
                    // Right between ``Apply`` and ``save`` finishing, a
                    // concurrent pre-save peek sees old ``[API]`` and begins
                    // sweeping it.
                    probes_for_race.set_configured(true);
                    let handle = tokio::spawn({
                        let p = probes_for_race.clone();
                        let t = stale_targets.clone();
                        async move { p.run_targets(t, Duration::from_secs(5)).await }
                    });
                    accepted_rx.await.unwrap();
                    *race_slot.lock().unwrap() = Some(handle);
                    Ok(())
                },
            )
            .await
            .unwrap();

        let _ = release_tx.send(());
        let handle = race_handle.lock().unwrap().take().unwrap();
        let raced = handle.await.unwrap();
        assert!(raced.probes.is_empty());
        assert!(!probes.has_configured());
        assert_eq!(probes.cached_if_present(), Some(Vec::new()));
        assert_eq!(alerts.summary_counts().1, 0);

        server.abort();
        let _ = panel.commands.send(Command::Quit);
        sup_task.await.unwrap();
    }
}
