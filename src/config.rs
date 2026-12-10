use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

pub const DEFAULT_ADDRESS: &str = "localhost";
pub const DEFAULT_PORT: u16 = 4500;
pub const DEFAULT_MAX_WS_CONNECTIONS: usize = 20;
pub const DEFAULT_WS_PUSH_INTERVAL: f64 = 1.0;
pub const DEFAULT_PROBE_TIMEOUT: f64 = 5.0;
/// The service check timeout Settings allows, in seconds. A hand-edited
/// value outside it is brought inside it where it is used (``probes``).
pub const MIN_PROBE_TIMEOUT: f64 = 0.1;
pub const MAX_PROBE_TIMEOUT: f64 = 120.0;
pub const DEFAULT_LOG_LEVEL: &str = "INFO";
pub const DEFAULT_LOG_ENABLED: bool = true;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    pub name: String,
    pub url: String,
}

fn default_probes() -> Vec<Probe> {
    vec![
        Probe {
            name: "edcs.app".into(),
            url: "https://edcs.app".into(),
        },
        Probe {
            name: "api.edcs.app".into(),
            url: "https://api.edcs.app".into(),
        },
    ]
}

/// The utilisation percentages at which a metric enters each band.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct UsageThreshold {
    pub warning: f64,
    pub critical: f64,
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageBand {
    Normal,
    Warning,
    Critical,
}

impl UsageThreshold {
    fn valid(self) -> bool {
        0.0 < self.warning && self.warning < self.critical && self.critical <= 100.0
    }

    fn or_default(self, default: Self) -> Self {
        if self.valid() { self } else { default }
    }

    /// Rates at a threshold already belong to the higher band.
    #[cfg(any(windows, test))]
    pub fn band(self, percent: f64) -> UsageBand {
        if percent >= self.critical {
            UsageBand::Critical
        } else if percent >= self.warning {
            UsageBand::Warning
        } else {
            UsageBand::Normal
        }
    }
}

/// The thresholds shared by the compact window and the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "UsageThresholdChanges")]
pub struct UsageThresholds {
    pub cpu: UsageThreshold,
    pub gpu: UsageThreshold,
    pub memory: UsageThreshold,
    pub disk: UsageThreshold,
}

impl Default for UsageThresholds {
    fn default() -> Self {
        let regular = UsageThreshold {
            warning: 80.0,
            critical: 95.0,
        };
        Self {
            cpu: regular,
            gpu: UsageThreshold {
                warning: 85.0,
                ..regular
            },
            memory: regular,
            disk: regular,
        }
    }
}

impl UsageThresholds {
    /// A hand-edited file can specify an invalid pair. Keep the other
    /// metrics' settings and fall back for that metric alone.
    fn with_valid_pairs(self) -> Self {
        let defaults = Self::default();
        Self {
            cpu: self.cpu.or_default(defaults.cpu),
            gpu: self.gpu.or_default(defaults.gpu),
            memory: self.memory.or_default(defaults.memory),
            disk: self.disk.or_default(defaults.disk),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageThresholdChange {
    warning: Option<f64>,
    critical: Option<f64>,
}

impl UsageThresholdChange {
    fn over(self, existing: UsageThreshold) -> UsageThreshold {
        UsageThreshold {
            warning: self.warning.unwrap_or(existing.warning),
            critical: self.critical.unwrap_or(existing.critical),
        }
    }
}

/// Missing thresholds use the default on file reads and the saved value
/// in a control API update.
#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageThresholdChanges {
    cpu: UsageThresholdChange,
    gpu: UsageThresholdChange,
    memory: UsageThresholdChange,
    disk: UsageThresholdChange,
}

impl UsageThresholdChanges {
    fn over(self, existing: UsageThresholds) -> UsageThresholds {
        UsageThresholds {
            cpu: self.cpu.over(existing.cpu),
            gpu: self.gpu.over(existing.gpu),
            memory: self.memory.over(existing.memory),
            disk: self.disk.over(existing.disk),
        }
    }
}

impl From<UsageThresholdChanges> for UsageThresholds {
    fn from(changes: UsageThresholdChanges) -> Self {
        changes.over(Self::default())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_log_enabled")]
    pub logging_enabled: bool,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default = "default_address")]
    pub address: String,
    #[serde(default = "default_port")]
    pub port_number: u16,
    #[serde(default = "default_max_ws")]
    pub max_ws_connections: usize,
    #[serde(default = "default_push_interval")]
    pub ws_push_interval: f64,
    #[serde(default = "default_probes")]
    pub probes: Vec<Probe>,
    #[serde(default = "default_probe_timeout")]
    pub probe_timeout: f64,
    #[serde(default)]
    pub usage_thresholds: UsageThresholds,
}

fn default_log_enabled() -> bool {
    DEFAULT_LOG_ENABLED
}
fn default_log_level() -> String {
    DEFAULT_LOG_LEVEL.into()
}
fn default_address() -> String {
    DEFAULT_ADDRESS.into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_max_ws() -> usize {
    DEFAULT_MAX_WS_CONNECTIONS
}
fn default_push_interval() -> f64 {
    DEFAULT_WS_PUSH_INTERVAL
}
fn default_probe_timeout() -> f64 {
    DEFAULT_PROBE_TIMEOUT
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            logging_enabled: DEFAULT_LOG_ENABLED,
            log_level: DEFAULT_LOG_LEVEL.into(),
            address: DEFAULT_ADDRESS.into(),
            port_number: DEFAULT_PORT,
            max_ws_connections: DEFAULT_MAX_WS_CONNECTIONS,
            ws_push_interval: DEFAULT_WS_PUSH_INTERVAL,
            probes: default_probes(),
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            usage_thresholds: UsageThresholds::default(),
        }
    }
}

/// The most WebSocket clients the cap can be set to.
pub const MAX_WS_CONNECTIONS_LIMIT: usize = 10_000;
/// The most service checks the probe list can hold.
pub const MAX_PROBES: usize = 50;
const LOG_LEVELS: [&str; 5] = ["DEBUG", "INFO", "WARNING", "WARN", "ERROR"];

impl Settings {
    /// Checks values that came from Settings before they are
    /// saved, and says what is wrong in words a person can act on. A file
    /// edited by hand is never checked this strictly (see
    /// ``load_settings``): the numbers that need it are kept in range
    /// where they are used instead (the tick interval by the sampler, the
    /// service check timeout by ``probes``).
    pub fn validate(&self) -> Result<(), String> {
        if self.address.trim().is_empty() {
            return Err("The address can't be empty.".into());
        }
        if self.port_number == 0 {
            return Err("The port must be between 1 and 65535.".into());
        }
        if self.max_ws_connections > MAX_WS_CONNECTIONS_LIMIT {
            return Err(format!(
                "The connection limit can't be more than {MAX_WS_CONNECTIONS_LIMIT}."
            ));
        }
        if !(0.1..=3600.0).contains(&self.ws_push_interval) {
            return Err("The update interval must be between 0.1 and 3600 seconds.".into());
        }
        if !(MIN_PROBE_TIMEOUT..=MAX_PROBE_TIMEOUT).contains(&self.probe_timeout) {
            return Err("The service check timeout must be between 0.1 and 120 seconds.".into());
        }
        for (name, threshold) in [
            ("CPU", self.usage_thresholds.cpu),
            ("GPU", self.usage_thresholds.gpu),
            ("memory", self.usage_thresholds.memory),
            ("disk", self.usage_thresholds.disk),
        ] {
            if !threshold.valid() {
                return Err(format!(
                    "The {name} warning threshold must be above 0%, below the critical threshold, and the critical threshold must be at most 100%."
                ));
            }
        }
        if !LOG_LEVELS.contains(&self.log_level.to_uppercase().as_str()) {
            return Err("The log level must be DEBUG, INFO, WARNING or ERROR.".into());
        }
        if self.probes.len() > MAX_PROBES {
            return Err(format!(
                "There can't be more than {MAX_PROBES} service checks."
            ));
        }
        for probe in &self.probes {
            if probe.name.trim().is_empty() {
                return Err("Every service check needs a name.".into());
            }
            if !is_web_address(&probe.url) {
                return Err(format!(
                    "The address for \"{}\" must start with http:// or https://.",
                    probe.name
                ));
            }
        }
        Ok(())
    }

    /// These settings with the keys of ``changes`` (a JSON object) laid
    /// over them, so a caller can send only what it wants to change.
    pub fn merged(&self, changes: &serde_json::Value) -> Result<Settings, String> {
        let Some(changes) = changes.as_object() else {
            return Err("Expected a JSON object of settings.".into());
        };
        let mut value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if let Some(current) = value.as_object_mut() {
            for (key, new) in changes {
                if key == "usage_thresholds" {
                    continue;
                }
                if !current.contains_key(key) {
                    return Err(format!("\"{key}\" isn't a setting."));
                }
                current.insert(key.clone(), new.clone());
            }
        }
        let invalid = |error| format!("That setting isn't valid: {error}");
        let mut settings: Self = serde_json::from_value(value).map_err(invalid)?;
        if let Some(new) = changes.get("usage_thresholds") {
            let changes: UsageThresholdChanges =
                serde_json::from_value(new.clone()).map_err(invalid)?;
            settings.usage_thresholds = changes.over(self.usage_thresholds);
        }
        Ok(settings)
    }
}

/// Whether ``url`` starts with ``http://`` or ``https://``, in any letter
/// case, as both Settings forms accept it (a URL's scheme ignores case).
pub fn is_web_address(url: &str) -> bool {
    let starts = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    starts("http://") || starts("https://")
}

pub fn settings_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".vigil")
}

pub fn settings_file() -> PathBuf {
    settings_dir().join("settings.json")
}

/// A message about the settings file, produced before the tracing
/// subscriber exists. ``main`` emits these once logging is up;
/// ``read_settings`` emits them at once.
pub enum Note {
    Info(String),
    Warn(String),
    Error(String),
}

impl Note {
    pub fn emit(self) {
        match self {
            Note::Info(m) => tracing::info!("{m}"),
            Note::Warn(m) => tracing::warn!("{m}"),
            Note::Error(m) => tracing::error!("{m}"),
        }
    }
}

/// Move the most recent legacy settings directory into place, including
/// any saved window state.
fn migrate_legacy(new: &Path, notes: &mut Vec<Note>) {
    if new.exists() {
        return;
    }
    let Some(old) = [".vigil-collector", ".psmonitor"]
        .into_iter()
        .map(|name| new.with_file_name(name))
        .find(|path| path.is_dir())
    else {
        return;
    };
    match fs::rename(&old, new) {
        Ok(()) => notes.push(Note::Info(format!(
            "Migrated settings: {} -> {}",
            old.display(),
            new.display()
        ))),
        Err(e) => notes.push(Note::Warn(format!(
            "Could not migrate legacy settings dir {} -> {}: {}",
            old.display(),
            new.display(),
            e
        ))),
    }
}

/// Read settings, creating the file with defaults on first run (after
/// moving a legacy settings folder into place, if there is one). Always
/// returns *something* — file errors fall through to defaults so the
/// server never refuses to start because of a malformed config.
/// ``peek_settings`` reads the file without writing anything.
pub fn load_settings() -> (Settings, Vec<Note>) {
    load_settings_at(&settings_dir())
}

fn load_settings_at(dir: &Path) -> (Settings, Vec<Note>) {
    let mut notes = Vec::new();
    migrate_legacy(dir, &mut notes);
    let path = dir.join("settings.json");
    if !path.exists() {
        if let Err(e) = fs::create_dir_all(dir) {
            notes.push(Note::Error(format!(
                "Failed to create settings dir {}: {}",
                dir.display(),
                e
            )));
            return (Settings::default(), notes);
        }
        let defaults = Settings::default();
        match serde_json::to_string_pretty(&defaults) {
            Ok(s) => match fs::write(&path, s) {
                Ok(()) => notes.push(Note::Info(format!(
                    "Created settings file at {}",
                    path.display()
                ))),
                Err(e) => notes.push(Note::Error(format!(
                    "Failed to write defaults to {}: {}",
                    path.display(),
                    e
                ))),
            },
            Err(e) => notes.push(Note::Error(format!("Failed to serialize defaults: {e}"))),
        }
        return (defaults, notes);
    }

    let settings = match fs::read_to_string(&path) {
        Ok(s) => match parse_settings(&s) {
            Ok(cfg) => cfg,
            Err(e) => {
                notes.push(Note::Error(format!(
                    "Failed to parse {}: {} — falling back to defaults",
                    path.display(),
                    e
                )));
                Settings::default()
            }
        },
        Err(e) => {
            notes.push(Note::Error(format!(
                "Failed to read {}: {} — falling back to defaults",
                path.display(),
                e
            )));
            Settings::default()
        }
    };
    (settings, notes)
}

/// Parse the settings file contents. Notepad and PowerShell 5's
/// ``Out-File`` save UTF-8 with a byte order mark, which serde_json
/// rejects; strip it so a settings file edited on Windows still parses.
fn parse_settings(raw: &str) -> serde_json::Result<Settings> {
    let mut settings: Settings = serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(raw))?;
    settings.usage_thresholds = settings.usage_thresholds.with_valid_pairs();
    Ok(settings)
}

/// Writes the settings file. The new contents go to a file beside it
/// first and are then moved into place, so a crash part-way through
/// can't leave a half-written settings file behind.
pub fn save_settings(settings: &Settings) -> std::io::Result<()> {
    let dir = settings_dir();
    fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    let tmp = dir.join("settings.json.tmp");
    fs::write(&tmp, json)?;
    fs::rename(&tmp, settings_file())
}

/// Where the desktop windows' own details (where each was, the compact
/// window's look, the full dashboard's local port) are remembered between
/// runs.
fn window_file() -> PathBuf {
    settings_dir().join("window.json")
}

/// Where one of the desktop windows was and how big, when it was last
/// closed: its restored (not maximised) rectangle in the pixels and
/// coordinates of Win32's ``WINDOWPLACEMENT``, and whether it was
/// maximised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub maximized: bool,
}

/// Which of the desktop windows: the compact one that the tray opens
/// (``compact/``), the one with the full dashboard (``window.rs``), or
/// Settings (``settings/``).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Only Windows has the windows, and a MinGW build without the
// ``window-on-mingw`` feature has the compact one and Settings but not
// the full dashboard's.
#[allow(dead_code)]
pub enum WindowKind {
    Compact,
    Full,
    Settings,
}

/// How the compact window was left: its theme, and whether it was
/// following the readings live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct WindowLook {
    pub dark: bool,
    pub live: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct WindowState {
    #[serde(default)]
    port: u16,
    /// The compact window's. It keeps the name it had when there was one
    /// window, which opened at this size, so that window's place carries
    /// over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<WindowPlace>,
    /// The full dashboard's window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    full: Option<WindowPlace>,
    /// The Settings window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<WindowPlace>,
    /// Vigil is dark unless told otherwise, and live unless paused, so
    /// each is written only once it has been changed.
    #[serde(default, skip_serializing_if = "is_false")]
    light: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    paused: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// What ``window.json`` holds, or nothing remembered if it is missing or
/// not in a form this version understands.
fn window_state() -> WindowState {
    fs::read_to_string(window_file())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Best effort: a window that can't be remembered still works.
fn remember_window_state(state: &WindowState) {
    if let Ok(json) = serde_json::to_string(state) {
        let _ = fs::create_dir_all(settings_dir());
        let _ = fs::write(window_file(), json);
    }
}

/// The local port the full dashboard's window used last time (its
/// private listener's), if any. Using the same one again keeps what the
/// dashboard stores in the window's browser (live or static mode, say),
/// which is kept per address and port.
pub fn window_port() -> Option<u16> {
    let port = window_state().port;
    (port != 0).then_some(port)
}

/// Remembers the full dashboard window's local port for next time.
pub fn remember_window_port(port: u16) {
    let mut state = window_state();
    if state.port != port {
        state.port = port;
        remember_window_state(&state);
    }
}

/// Where a desktop window was when it was last closed, if it has been.
#[allow(dead_code)]
pub fn window_place(kind: WindowKind) -> Option<WindowPlace> {
    let state = window_state();
    match kind {
        WindowKind::Compact => state.place,
        WindowKind::Full => state.full,
        WindowKind::Settings => state.settings,
    }
}

/// Remembers where a window is, so it opens there next time.
#[allow(dead_code)]
pub fn remember_window_place(kind: WindowKind, place: WindowPlace) {
    let mut state = window_state();
    let slot = match kind {
        WindowKind::Compact => &mut state.place,
        WindowKind::Full => &mut state.full,
        WindowKind::Settings => &mut state.settings,
    };
    if *slot != Some(place) {
        *slot = Some(place);
        remember_window_state(&state);
    }
}

/// How the compact window was left.
#[allow(dead_code)]
pub fn window_look() -> WindowLook {
    let state = window_state();
    WindowLook {
        dark: !state.light,
        live: !state.paused,
    }
}

/// Remembers the theme and whether the window follows the readings live.
#[allow(dead_code)]
pub fn remember_window_look(look: WindowLook) {
    let mut state = window_state();
    if state.light == look.dark || state.paused == look.live {
        state.light = !look.dark;
        state.paused = !look.live;
        remember_window_state(&state);
    }
}

/// ``load_settings`` for callers that run after logging is initialised.
/// Like it, it can move a ``~/.psmonitor`` folder into place and create
/// the settings file, and it logs a problem with the file on every call.
/// ``peek_settings`` reads the file without changing anything, and logs a
/// problem the first time it sees it, not on every call.
pub fn read_settings() -> Settings {
    let (settings, notes) = load_settings();
    for note in notes {
        note.emit();
    }
    settings
}

/// The last problem ``peek_settings`` logged, so the same one isn't
/// logged again on every call.
static PEEK_PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// The settings file as it is now, for callers that only look at it
/// (``/probes``, the compact window's service checks,
/// ``GET /control/settings`` and Settings as it opens). Unlike
/// ``read_settings`` it never creates, moves or rewrites anything. A
/// missing file reads as the defaults, and so does one that can't be read
/// or parsed; that problem is logged the first time it is seen, not on
/// every call. It waits on the disk, so
/// async code calls ``peek_settings_off_thread`` instead.
pub fn peek_settings() -> Settings {
    let result = peek_settings_at(&settings_file());
    let problem = result.as_ref().err().cloned();
    let fresh = worth_logging(
        &mut PEEK_PROBLEM.lock().unwrap_or_else(PoisonError::into_inner),
        problem,
    );
    if let Some(problem) = fresh {
        tracing::error!("{problem}");
    }
    result.unwrap_or_default()
}

/// ``peek_settings`` on tokio's blocking pool, so the runtime thread (and
/// with it every WebSocket session and the sampler's ticks) never waits
/// on the disk.
pub async fn peek_settings_off_thread() -> Settings {
    tokio::task::spawn_blocking(peek_settings)
        .await
        .unwrap_or_else(|e| {
            tracing::error!("Couldn't read the settings file: {e}");
            Settings::default()
        })
}

/// What the settings file at ``path`` holds, read without changing
/// anything: the defaults when there is no file, or the problem, in words
/// for the log, when it can't be read or parsed.
fn peek_settings_at(path: &Path) -> Result<Settings, String> {
    match fs::read_to_string(path) {
        Ok(raw) => parse_settings(&raw).map_err(|e| {
            format!(
                "Failed to parse {}: {e} — falling back to defaults",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(format!(
            "Failed to read {}: {e} — falling back to defaults",
            path.display()
        )),
    }
}

/// The problem to log now: ``problem``, unless it is the one logged last
/// time. ``last`` follows along, and is cleared once all is well again,
/// so a problem that comes back is logged again.
fn worth_logging(last: &mut Option<String>, problem: Option<String>) -> Option<String> {
    if problem == *last {
        return None;
    }
    last.clone_from(&problem);
    problem
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{
        Settings, UsageBand, UsageThresholds, WindowPlace, WindowState, is_web_address,
        load_settings_at, parse_settings, peek_settings_at, worth_logging,
    };

    #[test]
    fn window_file_from_before_places_still_reads() {
        let state: WindowState = serde_json::from_str(r#"{"port":4712}"#).unwrap();
        assert_eq!(state.port, 4712);
        assert_eq!(state.place, None);
        // And nothing is written for a place that was never remembered.
        assert_eq!(serde_json::to_string(&state).unwrap(), r#"{"port":4712}"#);
    }

    #[test]
    fn window_place_is_kept_beside_the_port() {
        let place = WindowPlace {
            x: -1200,
            y: 40,
            width: 420,
            height: 580,
            maximized: true,
        };
        let state = WindowState {
            port: 4712,
            place: Some(place),
            ..WindowState::default()
        };
        let back: WindowState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(back.port, 4712);
        assert_eq!(back.place, Some(place));
        assert_eq!(back.full, None);
    }

    #[test]
    fn each_window_has_its_own_place_and_the_look_is_kept_too() {
        let full = WindowPlace {
            x: 10,
            y: 20,
            width: 1180,
            height: 760,
            maximized: false,
        };
        let settings = WindowPlace {
            x: 300,
            y: 200,
            width: 420,
            height: 480,
            maximized: false,
        };
        let state = WindowState {
            port: 4712,
            full: Some(full),
            settings: Some(settings),
            light: true,
            paused: true,
            ..WindowState::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        let back: WindowState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.place, None);
        assert_eq!(back.full, Some(full));
        assert_eq!(back.settings, Some(settings));
        assert!(back.light && back.paused);
        // Dark and live are what a file that says nothing means.
        let quiet: WindowState = serde_json::from_str(r#"{"port":1}"#).unwrap();
        assert!(!quiet.light && !quiet.paused);
    }

    #[test]
    fn partial_settings_fill_in_defaults() {
        let s: Settings = serde_json::from_str(r#"{"port_number": 4700}"#).unwrap();
        assert_eq!(s.port_number, 4700);
        assert_eq!(s.address, super::DEFAULT_ADDRESS);
        assert_eq!(s.max_ws_connections, super::DEFAULT_MAX_WS_CONNECTIONS);
    }

    #[test]
    fn validate_explains_what_is_wrong() {
        let ok = Settings::default();
        assert!(ok.validate().is_ok());
        let bad = |change: fn(&mut Settings)| {
            let mut s = Settings::default();
            change(&mut s);
            s.validate().unwrap_err()
        };
        assert!(bad(|s| s.port_number = 0).contains("port"));
        assert!(bad(|s| s.address = "  ".into()).contains("address"));
        assert!(bad(|s| s.max_ws_connections = 10_001).contains("limit"));
        assert!(bad(|s| s.log_level = "LOUD".into()).contains("log level"));
        assert!(bad(|s| s.probes[0].url = "ftp://x".into()).contains("http"));
        assert!(bad(|s| s.probe_timeout = 120.5).contains("timeout"));
        assert!(bad(|s| s.probe_timeout = f64::NAN).contains("timeout"));
        assert!(bad(|s| s.usage_thresholds.cpu.warning = 95.0).contains("CPU warning threshold"));
        assert!(bad(|s| s.usage_thresholds.gpu.critical = 100.1).contains("GPU warning threshold"));
        assert!(
            bad(|s| s.usage_thresholds.memory.warning = 0.0).contains("memory warning threshold")
        );
    }

    #[test]
    fn manual_thresholds_keep_other_settings_and_default_invalid_pairs() {
        let settings = parse_settings(
            r#"{"port_number":4700,"usage_thresholds":{
                "cpu":{"warning":75},"gpu":{"critical":92},"disk":{"warning":95,"critical":90}
            }}"#,
        )
        .unwrap();
        let defaults = UsageThresholds::default();
        let thresholds = settings.usage_thresholds;
        assert_eq!(settings.port_number, 4700);
        assert_eq!(thresholds.cpu.warning, 75.0);
        assert_eq!(thresholds.cpu.critical, defaults.cpu.critical);
        assert_eq!(thresholds.gpu.warning, defaults.gpu.warning);
        assert_eq!(thresholds.gpu.critical, 92.0);
        assert_eq!(thresholds.memory, defaults.memory);
        assert_eq!(thresholds.disk, defaults.disk);
    }

    #[test]
    fn a_threshold_patch_preserves_other_fields_and_bands_include_the_boundary() {
        let settings = parse_settings(
            r#"{"usage_thresholds":{"gpu":{"warning":75,"critical":88},"disk":{"warning":87}}}"#,
        )
        .unwrap();
        let changed = settings
            .merged(&serde_json::json!({ "usage_thresholds": { "gpu": { "warning": 70.0 } } }))
            .unwrap();
        let thresholds = changed.usage_thresholds;
        assert_eq!(thresholds.disk, settings.usage_thresholds.disk);
        assert_eq!(
            thresholds.gpu.critical,
            settings.usage_thresholds.gpu.critical
        );
        assert_eq!(thresholds.gpu.band(69.9), UsageBand::Normal);
        assert_eq!(thresholds.gpu.band(70.0), UsageBand::Warning);
        assert_eq!(thresholds.gpu.band(88.0), UsageBand::Critical);
        assert!(changed.validate().is_ok());
    }

    #[test]
    fn validate_takes_web_addresses_in_any_letter_case() {
        let with_url = |url: &str| {
            let mut s = Settings::default();
            s.probes[0].url = url.into();
            s.validate()
        };
        for url in [
            "https://example.com",
            "HTTPS://example.com",
            "Http://example.com:8080/up",
            "hTtP://x",
        ] {
            assert!(with_url(url).is_ok(), "{url} should be taken");
        }
        for url in [
            "ftp://example.com",
            "https:/example.com",
            "example.com",
            "",
            "HTTPS:",
            // Letters outside ASCII, the second one across the place
            // where ``https://`` would end.
            "htt\u{e9}s://x",
            "https:/\u{e9}",
        ] {
            assert!(with_url(url).is_err(), "{url} should be refused");
        }
        assert!(is_web_address("HTTP://x") && !is_web_address("about:blank"));
    }

    /// A folder of its own under the system's temporary one, empty.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vigil-config-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn upgrading_moves_settings_and_window_state_from_vigil_collector() {
        let dir = scratch("vigil-collector");
        let current = dir.join(".vigil");
        let previous = dir.join(".vigil-collector");
        let oldest = dir.join(".psmonitor");
        fs::create_dir(&previous).unwrap();
        fs::create_dir(&oldest).unwrap();
        fs::write(previous.join("settings.json"), r#"{"port_number":4702}"#).unwrap();
        let window = r#"{"port":4703,"light":true}"#;
        fs::write(previous.join("window.json"), window).unwrap();
        fs::write(oldest.join("settings.json"), r#"{"port_number":4704}"#).unwrap();

        assert_eq!(load_settings_at(&current).0.port_number, 4702);
        assert_eq!(
            fs::read_to_string(current.join("window.json")).unwrap(),
            window
        );
        assert!(!previous.exists());
        assert_eq!(load_settings_at(&current).0.port_number, 4702);
        assert!(oldest.join("settings.json").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upgrading_still_reads_psmonitor_settings() {
        let dir = scratch("psmonitor");
        let current = dir.join(".vigil");
        let previous = dir.join(".psmonitor");
        fs::create_dir(&previous).unwrap();
        fs::write(previous.join("settings.json"), r#"{"port_number":4702}"#).unwrap();

        assert_eq!(load_settings_at(&current).0.port_number, 4702);
        assert!(current.join("settings.json").is_file());
        assert!(!previous.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn peeking_at_the_settings_never_writes() {
        let dir = scratch("peek");

        // No file: the defaults, and nothing is made.
        let missing_dir = dir.join("nowhere");
        let missing = missing_dir.join("settings.json");
        assert_eq!(peek_settings_at(&missing), Ok(Settings::default()));
        assert!(!missing_dir.exists());

        // A file that doesn't parse is a problem to log, and is left as
        // it was.
        let broken = dir.join("broken.json");
        fs::write(&broken, "{ \"port_number\": ").unwrap();
        let problem = peek_settings_at(&broken).unwrap_err();
        assert!(problem.contains("Failed to parse"), "{problem}");
        assert_eq!(fs::read_to_string(&broken).unwrap(), "{ \"port_number\": ");

        // A hand-edited file is read as it is, byte order mark and all,
        // and isn't rewritten.
        let edited = dir.join("edited.json");
        let raw = "\u{feff}{\"port_number\": 4702, \"probe_timeout\": 1e300}";
        fs::write(&edited, raw).unwrap();
        let settings = peek_settings_at(&edited).unwrap();
        assert_eq!(settings.port_number, 4702);
        assert_eq!(settings.probe_timeout, 1e300);
        assert_eq!(settings.address, super::DEFAULT_ADDRESS);
        assert_eq!(fs::read_to_string(&edited).unwrap(), raw);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_settings_problem_is_logged_once() {
        let mut last = None;
        let problem = |text: &str| Some(text.to_string());
        assert_eq!(worth_logging(&mut last, problem("bad")), problem("bad"));
        assert_eq!(worth_logging(&mut last, problem("bad")), None);
        assert_eq!(worth_logging(&mut last, problem("worse")), problem("worse"));
        // Fixed, then broken the same way again: logged again.
        assert_eq!(worth_logging(&mut last, None), None);
        assert_eq!(last, None);
        assert_eq!(worth_logging(&mut last, problem("worse")), problem("worse"));
    }

    #[test]
    fn merged_changes_only_the_keys_given() {
        let base = Settings::default();
        let changed = base
            .merged(&serde_json::json!({"port_number": 4800, "address": "0.0.0.0"}))
            .unwrap();
        assert_eq!(changed.port_number, 4800);
        assert_eq!(changed.address, "0.0.0.0");
        assert_eq!(changed.probes, base.probes);
        assert!(base.merged(&serde_json::json!({"nope": 1})).is_err());
        assert!(
            base.merged(&serde_json::json!({"port_number": "x"}))
                .is_err()
        );
        assert!(base.merged(&serde_json::json!([1])).is_err());
    }

    #[test]
    fn bom_is_stripped_before_parsing() {
        let s = super::parse_settings("\u{feff}{\"port_number\": 4701}").unwrap();
        assert_eq!(s.port_number, 4701);
        assert!(serde_json::from_str::<Settings>("\u{feff}{}").is_err());
    }
}
