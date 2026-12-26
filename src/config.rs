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
/// Upper bound accepted for temperature thresholds, in degrees Celsius.
pub const MAX_TEMP_THRESHOLD: f64 = 150.0;
/// Bounds and defaults for sustained alert evaluation and cooldowns.
pub const MIN_ALERT_SUSTAIN_SECS: u64 = 1;
pub const MAX_ALERT_SUSTAIN_SECS: u64 = 3600;
pub const DEFAULT_ALERT_SUSTAIN_SECS: u64 = 10;
pub const MAX_ALERT_COOLDOWN_SECS: u64 = 86_400;
pub const DEFAULT_ALERT_COOLDOWN_SECS: u64 = 300;
/// Supported webhook payload formats; ``auto`` picks from the URL.
pub const WEBHOOK_FORMATS: [&str; 5] = ["auto", "generic", "ntfy", "discord", "slack"];
/// Maximum byte length accepted for ``alerts.webhook_authorization``.
pub const MAX_WEBHOOK_AUTH_LEN: usize = 1024;
/// Allowed keys inside ``alerts.rules``, matching ``Incident::metric`` 1-to-1.
pub const ALERT_RULE_KEYS: [&str; 15] = [
    "cpu",
    "cpu_temp",
    "gpu",
    "gpu_temp",
    "memory",
    "swap",
    "disk",
    "disk_temp",
    "disk_growth",
    "battery",
    "pressure",
    "net_errors",
    "probe",
    "probe_slow",
    "probe_tls",
];

/// Maximum number of comma-separated entries in ``Probe::expected_status``.
pub const MAX_EXPECTED_STATUS_ITEMS: usize = 16;
/// Maximum byte length allowed for ``Probe::expected_status``.
pub const MAX_EXPECTED_STATUS_LEN: usize = 160;

/// Inclusive HTTP status code range (``100..=599``) parsed from
/// ``Probe::expected_status``.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusRange {
    pub start: u16,
    pub end: u16,
}

impl StatusRange {
    pub const fn contains(self, code: u16) -> bool {
        code >= self.start && code <= self.end
    }
}

/// Normalises an optional ``expected_status`` string by trimming surrounding
/// ASCII spaces and turning blank values into ``None``.
pub fn normalise_expected_status(raw: Option<&str>) -> Option<String> {
    raw.map(|s| s.trim_matches(' '))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_status_code_token(raw: &str) -> Option<u16> {
    let token = raw.trim_matches(' ');
    if token.len() != 3 || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let code: u16 = token.parse().ok()?;
    (100..=599).contains(&code).then_some(code)
}

/// Parses an optional ``Probe::expected_status`` specification into inclusive
/// HTTP status ranges.
///
/// Accepts up to ``MAX_EXPECTED_STATUS_LEN`` ASCII characters containing
/// comma-separated tokens (up to ``MAX_EXPECTED_STATUS_ITEMS``): exact 3-digit
/// HTTP codes (``200``), inclusive ranges (``200-299``), and case-insensitive
/// status class shorthands (``1xx``–``5xx``). An empty or space-only string
/// returns ``Ok(vec![])`` (meaning the default ``200..=399`` rule).
pub fn parse_expected_status(spec: &str) -> Result<Vec<StatusRange>, String> {
    let trimmed = spec.trim_matches(' ');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.len() > MAX_EXPECTED_STATUS_LEN {
        return Err(format!(
            "Expected status can't be longer than {MAX_EXPECTED_STATUS_LEN} characters."
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b',' | b'-' | b' ' | b'x' | b'X'))
    {
        return Err(
            "Expected status must use HTTP codes 100–599, ranges (200-299) or classes (2xx)."
                .into(),
        );
    }
    let parts: Vec<&str> = trimmed.split(',').collect();
    if parts.len() > MAX_EXPECTED_STATUS_ITEMS {
        return Err(format!(
            "Expected status can list at most {MAX_EXPECTED_STATUS_ITEMS} codes or ranges."
        ));
    }
    let mut ranges = Vec::with_capacity(parts.len());
    for raw_part in parts {
        let token = raw_part.trim_matches(' ');
        if token.is_empty() {
            return Err(
                "Expected status can't contain empty entries (use e.g. 200, 204, 200-299 or 2xx)."
                    .into(),
            );
        }
        let bytes = token.as_bytes();
        if bytes.len() == 3 && bytes[1..].eq_ignore_ascii_case(b"xx") {
            if (b'1'..=b'5').contains(&bytes[0]) {
                let start = u16::from(bytes[0] - b'0') * 100;
                ranges.push(StatusRange {
                    start,
                    end: start + 99,
                });
                continue;
            }
            return Err(
                "Expected status must use HTTP codes 100–599, ranges (200-299) or classes (2xx)."
                    .into(),
            );
        }
        if let Some((lo_raw, hi_raw)) = token.split_once('-') {
            let (Some(start), Some(end)) = (
                parse_status_code_token(lo_raw),
                parse_status_code_token(hi_raw),
            ) else {
                return Err(
                    "Expected status must use HTTP codes 100–599, ranges (200-299) or classes (2xx)."
                        .into(),
                );
            };
            if start > end {
                return Err(
                    "Expected status range start must not exceed its end (e.g. 200-299).".into(),
                );
            }
            ranges.push(StatusRange { start, end });
            continue;
        }
        let Some(code) = parse_status_code_token(token) else {
            return Err(
                "Expected status must use HTTP codes 100–599, ranges (200-299) or classes (2xx)."
                    .into(),
            );
        };
        ranges.push(StatusRange {
            start: code,
            end: code,
        });
    }
    Ok(ranges)
}

/// Evaluates whether HTTP status ``code`` satisfies ``spec``. Omitted, empty,
/// or hand-edited invalid values fall back safely to standard ``2xx``/``3xx``
/// (``200..=399``) without panicking.
pub fn matches_expected_status(code: u16, spec: Option<&str>) -> bool {
    let Some(raw) = spec.map(|s| s.trim_matches(' ')).filter(|s| !s.is_empty()) else {
        return (200..=399).contains(&code);
    };
    match parse_expected_status(raw) {
        Ok(ranges) if !ranges.is_empty() => ranges.iter().any(|r| r.contains(code)),
        _ => (200..=399).contains(&code),
    }
}

/// Forgiving deserialiser for ``Probe::expected_status`` accepting omitted,
/// ``null``, a string (``"200, 204"``), an integer (``200``), or an array of
/// non-empty strings/integers (``[200, "300-399"]``) in hand-edited
/// ``settings.json``.
fn deserialize_expected_status<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(normalise_expected_status(Some(&s))),
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .map(|code| Some(code.to_string()))
            .ok_or_else(|| {
                serde::de::Error::custom(
                    "expected_status must be a string, status code integer, or array of codes",
                )
            }),
        Some(serde_json::Value::Array(items)) => {
            if items.is_empty() {
                return Ok(None);
            }
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    serde_json::Value::String(s) => {
                        let trimmed = s.trim_matches(' ');
                        if trimmed.is_empty() {
                            return Err(serde::de::Error::custom(
                                "expected_status array items must not be empty",
                            ));
                        }
                        parts.push(trimmed.to_string());
                    }
                    serde_json::Value::Number(n) => {
                        let code = n.as_u64().ok_or_else(|| {
                            serde::de::Error::custom(
                                "expected_status array items must be strings or integers",
                            )
                        })?;
                        parts.push(code.to_string());
                    }
                    _ => {
                        return Err(serde::de::Error::custom(
                            "expected_status array items must be strings or integers",
                        ));
                    }
                }
            }
            Ok(Some(parts.join(", ")))
        }
        Some(_) => Err(serde::de::Error::custom(
            "expected_status must be a string, status code integer, or array of codes",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Probe {
    pub name: String,
    pub url: String,
    /// Optional expected HTTP status codes, inclusive ranges, or classes
    /// (for example ``"200"``, ``"200, 204"``, ``"200-299, 401"``, ``"2xx"``).
    /// Omitted when unset (defaults to ``200..=399``).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_expected_status"
    )]
    pub expected_status: Option<String>,
}

fn default_probes() -> Vec<Probe> {
    Vec::new()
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
    pub fn valid(self) -> bool {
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

/// The temperatures (in degrees Celsius) at which a sensor enters each alert band.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TempThreshold {
    pub warning: f64,
    pub critical: f64,
}

impl TempThreshold {
    pub fn valid(self) -> bool {
        0.0 < self.warning && self.warning < self.critical && self.critical <= MAX_TEMP_THRESHOLD
    }

    fn or_default(self, default: Self) -> Self {
        if self.valid() { self } else { default }
    }

    /// Temperatures at a threshold already belong to the higher band.
    #[cfg(any(windows, test))]
    pub fn band(self, celsius: f64) -> UsageBand {
        if !celsius.is_finite() {
            UsageBand::Normal
        } else if celsius >= self.critical {
            UsageBand::Critical
        } else if celsius >= self.warning {
            UsageBand::Warning
        } else {
            UsageBand::Normal
        }
    }
}

/// Temperature alert thresholds for CPU, GPU, and storage drives.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(from = "TempThresholdChanges")]
pub struct TempThresholds {
    pub cpu: TempThreshold,
    pub gpu: TempThreshold,
    pub disk: TempThreshold,
}

impl Default for TempThresholds {
    fn default() -> Self {
        Self {
            cpu: TempThreshold {
                warning: 75.0,
                critical: 90.0,
            },
            gpu: TempThreshold {
                warning: 80.0,
                critical: 92.0,
            },
            disk: TempThreshold {
                warning: 55.0,
                critical: 65.0,
            },
        }
    }
}

impl TempThresholds {
    fn with_valid_pairs(self) -> Self {
        let defaults = Self::default();
        Self {
            cpu: self.cpu.or_default(defaults.cpu),
            gpu: self.gpu.or_default(defaults.gpu),
            disk: self.disk.or_default(defaults.disk),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TempThresholdChange {
    warning: Option<f64>,
    critical: Option<f64>,
}

impl TempThresholdChange {
    fn over(self, existing: TempThreshold) -> TempThreshold {
        TempThreshold {
            warning: self.warning.unwrap_or(existing.warning),
            critical: self.critical.unwrap_or(existing.critical),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct TempThresholdChanges {
    cpu: TempThresholdChange,
    gpu: TempThresholdChange,
    disk: TempThresholdChange,
}

impl TempThresholdChanges {
    fn over(self, existing: TempThresholds) -> TempThresholds {
        TempThresholds {
            cpu: self.cpu.over(existing.cpu),
            gpu: self.gpu.over(existing.gpu),
            disk: self.disk.over(existing.disk),
        }
    }
}

impl From<TempThresholdChanges> for TempThresholds {
    fn from(changes: TempThresholdChanges) -> Self {
        changes.over(Self::default())
    }
}

/// Per-rule enable switches for ``AlertEngine`` (all ``true`` by default).
/// Field names match ``Incident::metric`` 1-to-1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "AlertRulesChanges")]
pub struct AlertRules {
    pub cpu: bool,
    pub cpu_temp: bool,
    pub gpu: bool,
    pub gpu_temp: bool,
    pub memory: bool,
    pub swap: bool,
    pub disk: bool,
    pub disk_temp: bool,
    pub disk_growth: bool,
    pub battery: bool,
    pub pressure: bool,
    pub net_errors: bool,
    pub probe: bool,
    pub probe_slow: bool,
    pub probe_tls: bool,
}

impl Default for AlertRules {
    fn default() -> Self {
        Self {
            cpu: true,
            cpu_temp: true,
            gpu: true,
            gpu_temp: true,
            memory: true,
            swap: true,
            disk: true,
            disk_temp: true,
            disk_growth: true,
            battery: true,
            pressure: true,
            net_errors: true,
            probe: true,
            probe_slow: true,
            probe_tls: true,
        }
    }
}

impl AlertRules {
    /// Whether any of the three service-probe alert rules is enabled.
    pub const fn any_probe_enabled(self) -> bool {
        self.probe || self.probe_slow || self.probe_tls
    }

    /// Looks up whether ``metric`` (an ``Incident::metric`` key) is enabled.
    pub fn is_enabled(self, metric: &str) -> bool {
        match metric {
            "cpu" => self.cpu,
            "cpu_temp" => self.cpu_temp,
            "gpu" => self.gpu,
            "gpu_temp" => self.gpu_temp,
            "memory" => self.memory,
            "swap" => self.swap,
            "disk" => self.disk,
            "disk_temp" => self.disk_temp,
            "disk_growth" => self.disk_growth,
            "battery" => self.battery,
            "pressure" => self.pressure,
            "net_errors" => self.net_errors,
            "probe" => self.probe,
            "probe_slow" => self.probe_slow,
            "probe_tls" => self.probe_tls,
            _ => true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AlertRulesChanges {
    cpu: Option<bool>,
    cpu_temp: Option<bool>,
    gpu: Option<bool>,
    gpu_temp: Option<bool>,
    memory: Option<bool>,
    swap: Option<bool>,
    disk: Option<bool>,
    disk_temp: Option<bool>,
    disk_growth: Option<bool>,
    battery: Option<bool>,
    pressure: Option<bool>,
    net_errors: Option<bool>,
    probe: Option<bool>,
    probe_slow: Option<bool>,
    probe_tls: Option<bool>,
}

impl AlertRulesChanges {
    fn over(self, existing: AlertRules) -> AlertRules {
        AlertRules {
            cpu: self.cpu.unwrap_or(existing.cpu),
            cpu_temp: self.cpu_temp.unwrap_or(existing.cpu_temp),
            gpu: self.gpu.unwrap_or(existing.gpu),
            gpu_temp: self.gpu_temp.unwrap_or(existing.gpu_temp),
            memory: self.memory.unwrap_or(existing.memory),
            swap: self.swap.unwrap_or(existing.swap),
            disk: self.disk.unwrap_or(existing.disk),
            disk_temp: self.disk_temp.unwrap_or(existing.disk_temp),
            disk_growth: self.disk_growth.unwrap_or(existing.disk_growth),
            battery: self.battery.unwrap_or(existing.battery),
            pressure: self.pressure.unwrap_or(existing.pressure),
            net_errors: self.net_errors.unwrap_or(existing.net_errors),
            probe: self.probe.unwrap_or(existing.probe),
            probe_slow: self.probe_slow.unwrap_or(existing.probe_slow),
            probe_tls: self.probe_tls.unwrap_or(existing.probe_tls),
        }
    }
}

impl From<AlertRulesChanges> for AlertRules {
    fn from(changes: AlertRulesChanges) -> Self {
        changes.over(Self::default())
    }
}

/// Sustained-breach alerting and notification sink configuration.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "AlertSettingsChanges")]
pub struct AlertSettings {
    pub enabled: bool,
    pub desktop_notifications: bool,
    pub sustain_seconds: u64,
    pub cooldown_seconds: u64,
    pub webhook_url: String,
    pub webhook_format: String,
    /// Optional HTTP ``Authorization`` header value sent on webhook ``POST``
    /// requests (for example ``Bearer <token>`` for private ``ntfy`` topics).
    /// Empty omits the header.
    pub webhook_authorization: String,
    /// Per-rule alert enable switches (all enabled by default).
    pub rules: AlertRules,
}

impl std::fmt::Debug for AlertSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertSettings")
            .field("enabled", &self.enabled)
            .field("desktop_notifications", &self.desktop_notifications)
            .field("sustain_seconds", &self.sustain_seconds)
            .field("cooldown_seconds", &self.cooldown_seconds)
            .field(
                "webhook_url",
                &if self.webhook_url.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("webhook_format", &self.webhook_format)
            .field(
                "webhook_authorization",
                &if self.webhook_authorization.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .field("rules", &self.rules)
            .finish()
    }
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            desktop_notifications: true,
            sustain_seconds: DEFAULT_ALERT_SUSTAIN_SECS,
            cooldown_seconds: DEFAULT_ALERT_COOLDOWN_SECS,
            webhook_url: String::new(),
            webhook_format: "auto".into(),
            webhook_authorization: String::new(),
            rules: AlertRules::default(),
        }
    }
}

impl AlertSettings {
    /// Brings hand-edited values safely inside valid bounds so a manual
    /// typo in ``settings.json`` never prevents start-up.
    fn sanitised(mut self) -> Self {
        self.sustain_seconds = self
            .sustain_seconds
            .clamp(MIN_ALERT_SUSTAIN_SECS, MAX_ALERT_SUSTAIN_SECS);
        self.cooldown_seconds = self.cooldown_seconds.min(MAX_ALERT_COOLDOWN_SECS);
        self.webhook_url = self.webhook_url.trim().to_string();
        let lower = self.webhook_format.trim().to_ascii_lowercase();
        self.webhook_format = if WEBHOOK_FORMATS.contains(&lower.as_str()) {
            lower
        } else {
            "auto".into()
        };
        self.webhook_authorization = self.webhook_authorization.trim_matches(' ').to_string();
        if !self.webhook_authorization.is_empty()
            && !is_webhook_auth_valid(&self.webhook_authorization)
        {
            tracing::warn!(
                "Ignoring invalid alerts.webhook_authorization in settings.json (must be <= {MAX_WEBHOOK_AUTH_LEN} printable ASCII characters)"
            );
            self.webhook_authorization.clear();
        }
        self
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AlertSettingsChanges {
    enabled: Option<bool>,
    desktop_notifications: Option<bool>,
    sustain_seconds: Option<u64>,
    cooldown_seconds: Option<u64>,
    webhook_url: Option<String>,
    webhook_format: Option<String>,
    webhook_authorization: Option<String>,
    rules: Option<AlertRulesChanges>,
}

impl AlertSettingsChanges {
    fn over(self, existing: AlertSettings) -> AlertSettings {
        AlertSettings {
            enabled: self.enabled.unwrap_or(existing.enabled),
            desktop_notifications: self
                .desktop_notifications
                .unwrap_or(existing.desktop_notifications),
            sustain_seconds: self.sustain_seconds.unwrap_or(existing.sustain_seconds),
            cooldown_seconds: self.cooldown_seconds.unwrap_or(existing.cooldown_seconds),
            webhook_url: self
                .webhook_url
                .map(|url| url.trim().to_string())
                .unwrap_or(existing.webhook_url),
            webhook_format: self
                .webhook_format
                .map(|fmt| fmt.trim().to_ascii_lowercase())
                .unwrap_or(existing.webhook_format),
            webhook_authorization: self
                .webhook_authorization
                .map(|auth| auth.trim_matches(' ').to_string())
                .unwrap_or(existing.webhook_authorization),
            rules: match self.rules {
                Some(changes) => changes.over(existing.rules),
                None => existing.rules,
            },
        }
    }
}

impl From<AlertSettingsChanges> for AlertSettings {
    fn from(changes: AlertSettingsChanges) -> Self {
        changes.over(Self::default())
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(default)]
    pub temp_thresholds: TempThresholds,
    #[serde(default)]
    pub alerts: AlertSettings,
    /// Optional shared bearer/basic/cookie token protecting the public HTTP/WS
    /// API (and ``GET /metrics``). Empty disables authentication (default).
    #[serde(default)]
    pub api_token: String,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("logging_enabled", &self.logging_enabled)
            .field("log_level", &self.log_level)
            .field("address", &self.address)
            .field("port_number", &self.port_number)
            .field("max_ws_connections", &self.max_ws_connections)
            .field("ws_push_interval", &self.ws_push_interval)
            .field("probes", &self.probes)
            .field("probe_timeout", &self.probe_timeout)
            .field("usage_thresholds", &self.usage_thresholds)
            .field("temp_thresholds", &self.temp_thresholds)
            .field("alerts", &self.alerts)
            .field(
                "api_token",
                &if self.api_token.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .finish()
    }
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
            temp_thresholds: TempThresholds::default(),
            alerts: AlertSettings::default(),
            api_token: String::new(),
        }
    }
}

/// The most WebSocket clients the cap can be set to.
pub const MAX_WS_CONNECTIONS_LIMIT: usize = 10_000;
/// The most service checks the probe list can hold.
pub const MAX_PROBES: usize = 50;
/// Maximum byte length accepted for the optional public ``api_token``.
pub const MAX_API_TOKEN_LEN: usize = 256;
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
        for (name, threshold) in [
            ("CPU", self.temp_thresholds.cpu),
            ("GPU", self.temp_thresholds.gpu),
            ("disk", self.temp_thresholds.disk),
        ] {
            if !threshold.valid() {
                return Err(format!(
                    "The {name} temperature warning must be above 0 °C, below the critical temperature, and at most {MAX_TEMP_THRESHOLD} °C."
                ));
            }
        }
        if !(MIN_ALERT_SUSTAIN_SECS..=MAX_ALERT_SUSTAIN_SECS).contains(&self.alerts.sustain_seconds)
        {
            return Err(format!(
                "The alert sustain window must be between {MIN_ALERT_SUSTAIN_SECS} and {MAX_ALERT_SUSTAIN_SECS} seconds."
            ));
        }
        if self.alerts.cooldown_seconds > MAX_ALERT_COOLDOWN_SECS {
            return Err(format!(
                "The alert cooldown can't be more than {MAX_ALERT_COOLDOWN_SECS} seconds."
            ));
        }
        let webhook = self.alerts.webhook_url.trim();
        if !webhook.is_empty() && !is_web_address(webhook) {
            return Err("The webhook address must start with http:// or https://.".into());
        }
        let format = self.alerts.webhook_format.trim().to_ascii_lowercase();
        if !WEBHOOK_FORMATS.contains(&format.as_str()) {
            return Err("The webhook format must be auto, generic, ntfy, discord or slack.".into());
        }
        let webhook_auth = self.alerts.webhook_authorization.trim_matches(' ');
        if !webhook_auth.is_empty() {
            if webhook_auth.len() > MAX_WEBHOOK_AUTH_LEN {
                return Err(format!(
                    "The webhook authorisation header can't be longer than {MAX_WEBHOOK_AUTH_LEN} characters."
                ));
            }
            if !is_webhook_auth_valid(webhook_auth) {
                return Err(
                    "The webhook authorisation header must use printable ASCII characters without line breaks."
                        .into(),
                );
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
        if !self.api_token.is_empty() {
            if self.api_token.len() > MAX_API_TOKEN_LEN {
                return Err(format!(
                    "The API token can't be longer than {MAX_API_TOKEN_LEN} characters."
                ));
            }
            if !is_api_token_chars_valid(&self.api_token) {
                return Err(
                    "The API token must use printable ASCII characters without spaces, quotes, commas, semicolons or backslashes."
                        .into(),
                );
            }
        }
        for probe in &self.probes {
            if probe.name.trim().is_empty() {
                return Err("Every service check needs a name.".into());
            }
            if !is_probe_address(&probe.url) {
                return Err(format!(
                    "The address for \"{}\" must start with http://, https:// or tcp://host:port.",
                    probe.name
                ));
            }
            if let Some(expected) = probe
                .expected_status
                .as_deref()
                .map(|s| s.trim_matches(' '))
                .filter(|s| !s.is_empty())
            {
                if parse_tcp_target(&probe.url).is_some() {
                    return Err(format!(
                        "Expected status codes only apply to http:// and https:// checks, not \"{}\".",
                        probe.name
                    ));
                }
                if let Err(err) = parse_expected_status(expected) {
                    return Err(format!(
                        "The expected status for \"{}\" is invalid: {err}",
                        probe.name
                    ));
                }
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
        if let Some(new_probes) = changes.get("probes") {
            let Some(items) = new_probes.as_array() else {
                return Err("Expected a JSON array for \"probes\".".into());
            };
            for item in items {
                reject_unknown_keys(item, "probes", &["name", "url", "expected_status"])?;
            }
        }
        let mut value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if let Some(current) = value.as_object_mut() {
            for (key, new) in changes {
                if matches!(
                    key.as_str(),
                    "usage_thresholds" | "temp_thresholds" | "alerts"
                ) {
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
            reject_unknown_threshold_keys(
                new,
                "usage_thresholds",
                &["cpu", "gpu", "memory", "disk"],
            )?;
            let changes: UsageThresholdChanges =
                serde_json::from_value(new.clone()).map_err(invalid)?;
            settings.usage_thresholds = changes.over(self.usage_thresholds);
        }
        if let Some(new) = changes.get("temp_thresholds") {
            reject_unknown_threshold_keys(new, "temp_thresholds", &["cpu", "gpu", "disk"])?;
            let changes: TempThresholdChanges =
                serde_json::from_value(new.clone()).map_err(invalid)?;
            settings.temp_thresholds = changes.over(self.temp_thresholds);
        }
        if let Some(new) = changes.get("alerts") {
            reject_unknown_keys(
                new,
                "alerts",
                &[
                    "enabled",
                    "desktop_notifications",
                    "sustain_seconds",
                    "cooldown_seconds",
                    "webhook_url",
                    "webhook_format",
                    "webhook_authorization",
                    "rules",
                ],
            )?;
            if let Some(rules) = new.get("rules") {
                reject_unknown_keys(rules, "alerts.rules", &ALERT_RULE_KEYS)?;
            }
            let changes: AlertSettingsChanges =
                serde_json::from_value(new.clone()).map_err(invalid)?;
            settings.alerts = changes.over(self.alerts.clone());
        }
        settings.api_token = settings.api_token.trim().to_string();
        for probe in &mut settings.probes {
            probe.expected_status = normalise_expected_status(probe.expected_status.as_deref());
        }
        Ok(settings)
    }
}

fn reject_unknown_keys(
    value: &serde_json::Value,
    section: &str,
    allowed: &[&str],
) -> Result<(), String> {
    let Some(map) = value.as_object() else {
        return Err(format!("Expected a JSON object for \"{section}\"."));
    };
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("\"{section}.{key}\" isn't a setting."));
        }
    }
    Ok(())
}

fn reject_unknown_threshold_keys(
    value: &serde_json::Value,
    section: &str,
    metrics: &[&str],
) -> Result<(), String> {
    reject_unknown_keys(value, section, metrics)?;
    if let Some(map) = value.as_object() {
        for (metric, pair) in map {
            reject_unknown_keys(
                pair,
                &format!("{section}.{metric}"),
                &["warning", "critical"],
            )?;
        }
    }
    Ok(())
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

/// Checks whether every byte in ``token`` is an RFC 6265 ``cookie-octet``
/// (printable ASCII ``0x21..=0x7E`` excluding ``"``, ``,``, ``;``, and ``\``)
/// so it round-trips cleanly in unquoted ``Set-Cookie`` / ``Cookie`` headers.
pub fn is_api_token_chars_valid(token: &str) -> bool {
    token
        .bytes()
        .all(|b| (0x21..=0x7E).contains(&b) && !matches!(b, b'"' | b',' | b';' | b'\\'))
}

/// Checks whether ``value`` is safe for an HTTP ``Authorization`` header:
/// at most ``MAX_WEBHOOK_AUTH_LEN`` bytes of printable ASCII (``0x20..=0x7E``,
/// permitting spaces such as ``Bearer <token>`` while rejecting CR, LF, NUL,
/// control characters, and non-ASCII bytes). Empty is valid (omits header).
pub fn is_webhook_auth_valid(value: &str) -> bool {
    value.len() <= MAX_WEBHOOK_AUTH_LEN && value.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

/// Parses a ``tcp://host:port`` (or ``tcp://[ipv6]:port``) service-check
/// target. Returns ``None`` if the scheme, host, or port (1–65535) is invalid.
pub fn parse_tcp_target(url: &str) -> Option<(String, u16)> {
    let prefix = url.get(..6)?;
    if !prefix.eq_ignore_ascii_case("tcp://") {
        return None;
    }
    let rest = &url[6..];
    if rest.is_empty()
        || rest.contains(['/', '?', '#', '@'])
        || rest.chars().any(char::is_whitespace)
    {
        return None;
    }
    let (host, port_str) = if let Some(after_open) = rest.strip_prefix('[') {
        let (h, after_close) = after_open.split_once(']')?;
        let p = after_close.strip_prefix(':')?;
        if h.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        (h, p)
    } else {
        let (h, p) = rest.rsplit_once(':')?;
        if h.contains(':') || h.contains('[') || h.contains(']') {
            return None;
        }
        (h, p)
    };
    if host.is_empty() {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((host.to_string(), port))
}

/// Whether ``url`` is an accepted service-check target: ``http://``,
/// ``https://``, or ``tcp://host:port``.
pub fn is_probe_address(url: &str) -> bool {
    is_web_address(url) || parse_tcp_target(url).is_some()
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
    settings.temp_thresholds = settings.temp_thresholds.with_valid_pairs();
    settings.alerts = settings.alerts.sanitised();
    settings.api_token = settings.api_token.trim().to_string();
    if !settings.api_token.is_empty()
        && (settings.api_token.len() > MAX_API_TOKEN_LEN
            || !is_api_token_chars_valid(&settings.api_token))
    {
        tracing::warn!(
            "Ignoring invalid api_token in settings.json (must be <= {MAX_API_TOKEN_LEN} RFC 6265 cookie-safe ASCII chars)"
        );
        settings.api_token.clear();
    }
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
/// (``compact/``), its collapsed horizontal HUD strip (``Hud``), the full
/// dashboard (``window.rs``), or Settings (``settings/``).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Only Windows has the windows, and a MinGW build without the
// ``window-on-mingw`` feature has the compact one and Settings but not
// the full dashboard's.
#[allow(dead_code)]
pub enum WindowKind {
    Compact,
    Hud,
    Full,
    Settings,
}

/// Which column Top Processes in the compact window is sorted by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Gpu,
    Memory,
}

#[allow(dead_code)]
impl ProcessSort {
    /// Serialised token stored in ``window.json`` (empty string for default
    /// ``Cpu`` so untouched configs omit the field).
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessSort::Cpu => "",
            ProcessSort::Gpu => "gpu",
            ProcessSort::Memory => "memory",
        }
    }

    /// Parses a ``window.json`` token case-insensitively, falling back to
    /// ``ProcessSort::Cpu`` for empty, legacy, or unknown values.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gpu" => ProcessSort::Gpu,
            "memory" | "mem" => ProcessSort::Memory,
            _ => ProcessSort::Cpu,
        }
    }
}

/// Selected time span for the compact window's sparklines (backed by the
/// shared 900-sample ``HistoryStore``).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SparkSpan {
    #[default]
    OneMinute,
    FiveMinutes,
    FifteenMinutes,
}

#[allow(dead_code)]
impl SparkSpan {
    /// Serialised token stored in ``window.json`` (empty string for default
    /// ``OneMinute`` so untouched configs omit the field).
    pub fn as_str(self) -> &'static str {
        match self {
            SparkSpan::OneMinute => "",
            SparkSpan::FiveMinutes => "5m",
            SparkSpan::FifteenMinutes => "15m",
        }
    }

    /// Parses a ``window.json`` token case-insensitively, falling back to
    /// ``SparkSpan::OneMinute`` for empty, legacy, or unknown values.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "5m" => SparkSpan::FiveMinutes,
            "15m" => SparkSpan::FifteenMinutes,
            _ => SparkSpan::OneMinute,
        }
    }

    /// Number of samples represented by this span at the default 1 s tick rate.
    pub const fn points(self) -> usize {
        match self {
            SparkSpan::OneMinute => 60,
            SparkSpan::FiveMinutes => 300,
            SparkSpan::FifteenMinutes => 900,
        }
    }
}

/// Upper bound on persisted expanded disk mountpoint keys in ``window.json``
/// so hand-edited files or transient mounts cannot grow unboundedly.
#[allow(dead_code)]
pub const MAX_EXPANDED_DISKS: usize = 32;

/// Trims, deduplicates (preserving order), drops empty entries, and caps a
/// list of expanded disk mountpoint keys for ``window.json``.
#[allow(dead_code)]
pub fn normalise_expanded_disks(keys: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in keys {
        let key = raw.trim();
        if key.is_empty() || out.iter().any(|existing: &String| existing == key) {
            continue;
        }
        out.push(key.to_string());
        if out.len() >= MAX_EXPANDED_DISKS {
            break;
        }
    }
    out
}

/// Supported bounds and default for configurable horizontal HUD strip opacity
/// (in percent). Hand-edited ``window.json`` values outside this range are
/// clamped on load and save so the overlay never becomes invisible.
#[allow(dead_code)]
pub const HUD_OPACITY_MIN: u8 = 60;
#[allow(dead_code)]
pub const HUD_OPACITY_MAX: u8 = 100;
#[allow(dead_code)]
pub const DEFAULT_HUD_OPACITY: u8 = 100;

/// Brings a HUD opacity percentage safely inside ``60..=100``.
#[allow(dead_code)]
pub fn clamp_hud_opacity(raw: u8) -> u8 {
    raw.clamp(HUD_OPACITY_MIN, HUD_OPACITY_MAX)
}

/// Overlay behaviour and visible segment toggles for the horizontal HUD strip,
/// exchanged as a single unit between the compact window, Settings, and tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct HudPrefs {
    pub click_through: bool,
    pub hide_taskbar: bool,
    pub opacity: u8,
    pub hover_brighten: bool,
    pub show_temps: bool,
    pub show_vram: bool,
    pub show_net: bool,
    pub show_disk: bool,
    pub show_battery: bool,
}

impl Default for HudPrefs {
    fn default() -> Self {
        Self {
            click_through: false,
            hide_taskbar: false,
            opacity: DEFAULT_HUD_OPACITY,
            hover_brighten: false,
            show_temps: true,
            show_vram: false,
            show_net: true,
            show_disk: false,
            show_battery: false,
        }
    }
}

/// Card visibility and auto-fit height preferences for the compact window,
/// exchanged as a single unit between the compact window and Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct CompactCardPrefs {
    pub show_platform: bool,
    pub show_cpu: bool,
    pub show_gpu: bool,
    pub show_memory: bool,
    pub show_disks: bool,
    pub collapse_secondary_disks: bool,
    pub show_network: bool,
    pub show_battery: bool,
    pub show_services: bool,
    pub show_processes: bool,
    pub auto_fit_height: bool,
}

impl Default for CompactCardPrefs {
    fn default() -> Self {
        Self {
            show_platform: true,
            show_cpu: true,
            show_gpu: true,
            show_memory: true,
            show_disks: true,
            collapse_secondary_disks: false,
            show_network: true,
            show_battery: true,
            show_services: true,
            show_processes: true,
            auto_fit_height: false,
        }
    }
}

#[allow(dead_code)]
impl CompactCardPrefs {
    /// Whether at least one compact card or panel is enabled for display.
    pub const fn has_any_visible_card(self) -> bool {
        self.show_platform
            || self.show_cpu
            || self.show_gpu
            || self.show_memory
            || self.show_disks
            || self.show_network
            || self.show_battery
            || self.show_services
            || self.show_processes
    }
}

/// User theme preference persisted in ``window.json``.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    Auto,
}

#[allow(dead_code)]
impl ThemeMode {
    /// Persisted token for ``window.json`` (omitted as ``""`` when ``Dark``).
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Dark => "",
            ThemeMode::Light => "light",
            ThemeMode::Auto => "auto",
        }
    }

    /// Explicit wire token for WebView2 IPC and tooltips.
    pub fn wire_name(self) -> &'static str {
        match self {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
            ThemeMode::Auto => "auto",
        }
    }

    /// Parses a persisted or IPC theme name, falling back to ``Dark`` on
    /// unknown values.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => ThemeMode::Light,
            "auto" | "system" => ThemeMode::Auto,
            _ => ThemeMode::Dark,
        }
    }

    /// Cycles ``Dark -> Light -> Auto -> Dark`` for single-button / ``T`` controls.
    pub fn next(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Auto,
            ThemeMode::Auto => ThemeMode::Dark,
        }
    }

    /// Resolves whether Vigil should render its dark palette given the OS
    /// preference ``system_dark``.
    pub fn resolve(self, system_dark: bool) -> bool {
        match self {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => system_dark,
        }
    }
}

/// Display temperature unit persisted in ``window.json``.
///
/// All collector metrics, wire JSON, Prometheus gauges, alert thresholds, and
/// diagnostics remain canonical in degrees Celsius; this enum only controls
/// display formatting across native windows, the tray tooltip, and WebView2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum TempUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

#[allow(dead_code)]
impl TempUnit {
    /// Persisted token for ``window.json`` (omitted as ``""`` for default
    /// ``Celsius``).
    pub fn as_str(self) -> &'static str {
        match self {
            TempUnit::Celsius => "",
            TempUnit::Fahrenheit => "f",
        }
    }

    /// Explicit wire token for WebView2 IPC and ``localStorage`` seeding.
    pub fn wire_name(self) -> &'static str {
        match self {
            TempUnit::Celsius => "c",
            TempUnit::Fahrenheit => "f",
        }
    }

    /// Parses a persisted or IPC temperature unit, falling back to ``Celsius``
    /// on empty or unknown values.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "f" | "fahrenheit" | "°f" => TempUnit::Fahrenheit,
            _ => TempUnit::Celsius,
        }
    }

    /// Display symbol (``"°C"`` or ``"°F"``).
    pub const fn symbol(self) -> &'static str {
        match self {
            TempUnit::Celsius => "°C",
            TempUnit::Fahrenheit => "°F",
        }
    }

    /// Converts a canonical Celsius reading into this display unit.
    pub fn convert(self, celsius: f64) -> f64 {
        match self {
            TempUnit::Celsius => celsius,
            TempUnit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
        }
    }

    /// Flips ``Celsius`` to ``Fahrenheit`` and vice versa.
    pub const fn toggle(self) -> Self {
        match self {
            TempUnit::Celsius => TempUnit::Fahrenheit,
            TempUnit::Fahrenheit => TempUnit::Celsius,
        }
    }

    /// Formats a whole-degree temperature with a space before the symbol
    /// (``"54 °C"`` / ``"129 °F"``) for compact cards and drawers.
    pub fn format_whole(self, celsius: f64) -> String {
        format!("{:.0} {}", self.convert(celsius), self.symbol())
    }

    /// Formats a compact whole-degree temperature without an inner space
    /// (``"54°C"`` / ``"129°F"``) for the horizontal HUD strip and tray tooltip.
    pub fn format_compact(self, celsius: f64) -> String {
        format!("{:.0}{}", self.convert(celsius), self.symbol())
    }
}

/// How the compact window was left: its theme mode, its display temperature
/// unit, whether it was following the readings live, whether it stays above
/// other windows, whether it is collapsed to the horizontal HUD strip, its HUD
/// overlay and segment options, its card visibility and auto-fit height
/// preferences, its tray-flyout behaviour, whether its expandable panels (CPU
/// cores, GPU adapters, secondary drives, network interfaces, Services, and
/// Top Processes) were open, which GPU adapter is selected, its sparkline span
/// and temperature mode, and which column Top Processes is sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct WindowLook {
    pub theme: ThemeMode,
    pub temp_unit: TempUnit,
    pub live: bool,
    pub always_on_top: bool,
    pub hud: bool,
    pub hud_click_through: bool,
    pub hud_hide_taskbar: bool,
    pub hud_opacity: u8,
    pub hud_hover_brighten: bool,
    pub hud_show_temps: bool,
    pub hud_show_vram: bool,
    pub hud_show_net: bool,
    pub hud_show_disk: bool,
    pub hud_show_battery: bool,
    pub show_platform: bool,
    pub show_cpu: bool,
    pub show_gpu: bool,
    pub show_memory: bool,
    pub show_disks: bool,
    pub collapse_secondary_disks: bool,
    pub secondary_disks_open: bool,
    pub show_network: bool,
    pub show_battery: bool,
    pub show_services: bool,
    pub show_processes: bool,
    pub auto_fit_height: bool,
    pub tray_flyout: bool,
    pub flyout_dismiss_on_blur: bool,
    pub cpu_cores_open: bool,
    pub gpu_adapters_open: bool,
    pub gpu_index: u8,
    pub net_interfaces_open: bool,
    pub services_open: bool,
    pub processes_all: bool,
    pub process_sort: ProcessSort,
    pub spark_span: SparkSpan,
    pub spark_temps: bool,
}

impl Default for WindowLook {
    fn default() -> Self {
        let hud = HudPrefs::default();
        let cards = CompactCardPrefs::default();
        let flyout = FlyoutPrefs::default();
        Self {
            theme: ThemeMode::Dark,
            temp_unit: TempUnit::Celsius,
            live: true,
            always_on_top: false,
            hud: false,
            hud_click_through: hud.click_through,
            hud_hide_taskbar: hud.hide_taskbar,
            hud_opacity: hud.opacity,
            hud_hover_brighten: hud.hover_brighten,
            hud_show_temps: hud.show_temps,
            hud_show_vram: hud.show_vram,
            hud_show_net: hud.show_net,
            hud_show_disk: hud.show_disk,
            hud_show_battery: hud.show_battery,
            show_platform: cards.show_platform,
            show_cpu: cards.show_cpu,
            show_gpu: cards.show_gpu,
            show_memory: cards.show_memory,
            show_disks: cards.show_disks,
            collapse_secondary_disks: cards.collapse_secondary_disks,
            secondary_disks_open: false,
            show_network: cards.show_network,
            show_battery: cards.show_battery,
            show_services: cards.show_services,
            show_processes: cards.show_processes,
            auto_fit_height: cards.auto_fit_height,
            tray_flyout: flyout.tray_flyout,
            flyout_dismiss_on_blur: flyout.dismiss_on_blur,
            cpu_cores_open: false,
            gpu_adapters_open: false,
            gpu_index: 0,
            net_interfaces_open: false,
            services_open: false,
            processes_all: false,
            process_sort: ProcessSort::Cpu,
            spark_span: SparkSpan::OneMinute,
            spark_temps: false,
        }
    }
}

#[allow(dead_code)]
impl WindowLook {
    /// Resolves whether the dark palette is active given the OS preference.
    pub fn resolved_dark(&self, system_dark: bool) -> bool {
        self.theme.resolve(system_dark)
    }

    pub fn hud_prefs(&self) -> HudPrefs {
        HudPrefs {
            click_through: self.hud_click_through,
            hide_taskbar: self.hud_hide_taskbar,
            opacity: clamp_hud_opacity(self.hud_opacity),
            hover_brighten: self.hud_hover_brighten,
            show_temps: self.hud_show_temps,
            show_vram: self.hud_show_vram,
            show_net: self.hud_show_net,
            show_disk: self.hud_show_disk,
            show_battery: self.hud_show_battery,
        }
    }

    pub fn with_hud_prefs(self, prefs: HudPrefs) -> Self {
        Self {
            hud_click_through: prefs.click_through,
            hud_hide_taskbar: prefs.hide_taskbar,
            hud_opacity: clamp_hud_opacity(prefs.opacity),
            hud_hover_brighten: prefs.hover_brighten,
            hud_show_temps: prefs.show_temps,
            hud_show_vram: prefs.show_vram,
            hud_show_net: prefs.show_net,
            hud_show_disk: prefs.show_disk,
            hud_show_battery: prefs.show_battery,
            ..self
        }
    }

    pub fn card_prefs(&self) -> CompactCardPrefs {
        CompactCardPrefs {
            show_platform: self.show_platform,
            show_cpu: self.show_cpu,
            show_gpu: self.show_gpu,
            show_memory: self.show_memory,
            show_disks: self.show_disks,
            collapse_secondary_disks: self.collapse_secondary_disks,
            show_network: self.show_network,
            show_battery: self.show_battery,
            show_services: self.show_services,
            show_processes: self.show_processes,
            auto_fit_height: self.auto_fit_height,
        }
    }

    pub fn with_card_prefs(self, prefs: CompactCardPrefs) -> Self {
        Self {
            show_platform: prefs.show_platform,
            show_cpu: prefs.show_cpu,
            show_gpu: prefs.show_gpu,
            show_memory: prefs.show_memory,
            show_disks: prefs.show_disks,
            collapse_secondary_disks: prefs.collapse_secondary_disks,
            show_network: prefs.show_network,
            show_battery: prefs.show_battery,
            show_services: prefs.show_services,
            show_processes: prefs.show_processes,
            auto_fit_height: prefs.auto_fit_height,
            ..self
        }
    }

    pub fn flyout_prefs(&self) -> FlyoutPrefs {
        FlyoutPrefs {
            tray_flyout: self.tray_flyout,
            dismiss_on_blur: self.flyout_dismiss_on_blur,
        }
    }

    pub fn with_flyout_prefs(self, prefs: FlyoutPrefs) -> Self {
        Self {
            tray_flyout: prefs.tray_flyout,
            flyout_dismiss_on_blur: prefs.dismiss_on_blur,
            ..self
        }
    }
}

/// Anchored tray-flyout behaviour for the compact window, persisted in
/// ``window.json``.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct FlyoutPrefs {
    pub tray_flyout: bool,
    pub dismiss_on_blur: bool,
}

impl Default for FlyoutPrefs {
    fn default() -> Self {
        Self {
            tray_flyout: false,
            dismiss_on_blur: true,
        }
    }
}

/// Windows tray and global shortcut preferences persisted in ``window.json``.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct DesktopPrefs {
    pub tray_meter: bool,
    pub tray_single_click: bool,
    pub hotkey: String,
    pub click_through_hotkey: String,
}

/// Update preferences persisted alongside window state in ``window.json``
/// so skipping a version or toggling launch checks never rewrites
/// ``settings.json`` or restarts the public listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePrefs {
    pub check_on_launch: bool,
    pub skipped_version: Option<String>,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            check_on_launch: true,
            skipped_version: None,
        }
    }
}

impl UpdatePrefs {
    pub fn normalise_version(raw: &str) -> Option<String> {
        let cleaned = raw.trim().trim_start_matches(['v', 'V']);
        (!cleaned.is_empty()).then(|| cleaned.to_string())
    }

    pub fn is_version_skipped(&self, version: &str) -> bool {
        let Some(skipped) = self.skipped_version.as_deref() else {
            return false;
        };
        let Some(norm_ver) = Self::normalise_version(version) else {
            return false;
        };
        skipped.eq_ignore_ascii_case(&norm_ver)
    }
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
    /// The horizontal HUD strip's placement, remembered separately from the
    /// full compact card stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hud: Option<WindowPlace>,
    /// The full dashboard's window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    full: Option<WindowPlace>,
    /// The Settings window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<WindowPlace>,
    /// Vigil is dark unless told otherwise, and live unless paused, so
    /// each is written only once it has been changed. ``theme`` carries
    /// ``"light"`` or ``"auto"`` (omitted for ``"dark"``); ``light`` is kept
    /// alongside it so older versions reading ``window.json`` still see light
    /// mode and legacy ``light: true`` files migrate cleanly.
    #[serde(default, skip_serializing_if = "is_false")]
    light: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    theme: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    temp_unit: String,
    #[serde(default, skip_serializing_if = "is_false")]
    paused: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    always_on_top: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_mode: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_click_through: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_hide_taskbar: bool,
    /// Configured HUD opacity in percent (``60..=100``); omitted when at the
    /// default ``100`` so untouched ``window.json`` files stay compact.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_hud_opacity"
    )]
    hud_opacity: Option<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_hover_brighten: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_hide_temps: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_show_vram: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_hide_net: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_show_disk: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hud_show_battery: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_platform: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_cpu: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_gpu: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_memory: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_disks: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    collapse_secondary_disks: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    secondary_disks_open: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_network: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_battery: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_services: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_processes: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    auto_fit_height: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    tray_flyout: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    flyout_keep_open: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    cpu_cores_open: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    gpu_adapters_open: bool,
    /// Selected GPU adapter index when multiple cards are present (omitted when 0).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_gpu_index"
    )]
    gpu_index: Option<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    net_interfaces_open: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disks_open: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    services_open: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    processes_all: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    process_sort: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    spark_span: String,
    #[serde(default, skip_serializing_if = "is_false")]
    spark_temps: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    tray_meter: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    tray_single_click: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    hotkey: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    click_through_hotkey: String,
    /// Vigil checks for updates on launch unless turned off.
    #[serde(default, skip_serializing_if = "is_false")]
    no_update_check: bool,
    /// Release version the user chose to skip automatic notices for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    skipped_update: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Deserialises ``hud_opacity`` leniently so a hand-edited negative or
/// oversized integer clamps cleanly inside ``60..=100`` instead of discarding
/// the entire ``window.json`` file.
fn deserialize_hud_opacity<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<i64>::deserialize(deserializer)?;
    Ok(raw.map(|v| clamp_hud_opacity(v.clamp(0, 255) as u8)))
}

/// Deserialises ``gpu_index`` leniently so a hand-edited negative or oversized
/// integer clamps cleanly inside ``0..=255`` without discarding ``window.json``.
fn deserialize_gpu_index<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<i64>::deserialize(deserializer)?;
    Ok(raw.map(|v| v.clamp(0, 255) as u8).filter(|&idx| idx > 0))
}

/// What ``window.json`` holds, or nothing remembered if it is missing or
/// not in a form this version understands. Strips a leading UTF-8 BOM so
/// files edited by Windows Notepad or PowerShell still parse cleanly.
fn window_state() -> WindowState {
    fs::read_to_string(window_file())
        .ok()
        .and_then(|raw| parse_window_state(&raw))
        .unwrap_or_default()
}

fn parse_window_state(raw: &str) -> Option<WindowState> {
    serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(raw)).ok()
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
        WindowKind::Hud => state.hud,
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
        WindowKind::Hud => &mut state.hud,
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
    window_look_from(&window_state())
}

#[allow(dead_code)]
fn window_look_from(state: &WindowState) -> WindowLook {
    let theme = if !state.theme.trim().is_empty() {
        ThemeMode::from_str_lossy(&state.theme)
    } else if state.light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    WindowLook {
        theme,
        temp_unit: TempUnit::from_str_lossy(&state.temp_unit),
        live: !state.paused,
        always_on_top: state.always_on_top,
        hud: state.hud_mode,
        hud_click_through: state.hud_click_through,
        hud_hide_taskbar: state.hud_hide_taskbar,
        hud_opacity: state
            .hud_opacity
            .map(clamp_hud_opacity)
            .unwrap_or(DEFAULT_HUD_OPACITY),
        hud_hover_brighten: state.hud_hover_brighten,
        hud_show_temps: !state.hud_hide_temps,
        hud_show_vram: state.hud_show_vram,
        hud_show_net: !state.hud_hide_net,
        hud_show_disk: state.hud_show_disk,
        hud_show_battery: state.hud_show_battery,
        show_platform: !state.hide_platform,
        show_cpu: !state.hide_cpu,
        show_gpu: !state.hide_gpu,
        show_memory: !state.hide_memory,
        show_disks: !state.hide_disks,
        collapse_secondary_disks: state.collapse_secondary_disks,
        secondary_disks_open: state.secondary_disks_open,
        show_network: !state.hide_network,
        show_battery: !state.hide_battery,
        show_services: !state.hide_services,
        show_processes: !state.hide_processes,
        auto_fit_height: state.auto_fit_height,
        tray_flyout: state.tray_flyout,
        flyout_dismiss_on_blur: !state.flyout_keep_open,
        cpu_cores_open: state.cpu_cores_open,
        gpu_adapters_open: state.gpu_adapters_open,
        gpu_index: state.gpu_index.unwrap_or(0),
        net_interfaces_open: state.net_interfaces_open,
        services_open: state.services_open,
        processes_all: state.processes_all,
        process_sort: ProcessSort::from_str_lossy(&state.process_sort),
        spark_span: SparkSpan::from_str_lossy(&state.spark_span),
        spark_temps: state.spark_temps,
    }
}

/// Applies ``look`` onto ``state``, returning whether any persisted field
/// changed.
#[allow(dead_code)]
fn apply_window_look(state: &mut WindowState, look: WindowLook) -> bool {
    let theme_token = look.theme.as_str();
    let stored_light = look.theme == ThemeMode::Light;
    let temp_unit_token = look.temp_unit.as_str();
    let sort_token = look.process_sort.as_str();
    let span_token = look.spark_span.as_str();
    let opacity = clamp_hud_opacity(look.hud_opacity);
    let stored_opacity = (opacity != DEFAULT_HUD_OPACITY).then_some(opacity);
    let stored_gpu_index = (look.gpu_index > 0).then_some(look.gpu_index);
    if state.light != stored_light
        || state.theme != theme_token
        || state.temp_unit != temp_unit_token
        || state.paused == look.live
        || state.always_on_top != look.always_on_top
        || state.hud_mode != look.hud
        || state.hud_click_through != look.hud_click_through
        || state.hud_hide_taskbar != look.hud_hide_taskbar
        || state.hud_opacity != stored_opacity
        || state.hud_hover_brighten != look.hud_hover_brighten
        || state.hud_hide_temps == look.hud_show_temps
        || state.hud_show_vram != look.hud_show_vram
        || state.hud_hide_net == look.hud_show_net
        || state.hud_show_disk != look.hud_show_disk
        || state.hud_show_battery != look.hud_show_battery
        || state.hide_platform == look.show_platform
        || state.hide_cpu == look.show_cpu
        || state.hide_gpu == look.show_gpu
        || state.hide_memory == look.show_memory
        || state.hide_disks == look.show_disks
        || state.collapse_secondary_disks != look.collapse_secondary_disks
        || state.secondary_disks_open != look.secondary_disks_open
        || state.hide_network == look.show_network
        || state.hide_battery == look.show_battery
        || state.hide_services == look.show_services
        || state.hide_processes == look.show_processes
        || state.auto_fit_height != look.auto_fit_height
        || state.tray_flyout != look.tray_flyout
        || state.flyout_keep_open == look.flyout_dismiss_on_blur
        || state.cpu_cores_open != look.cpu_cores_open
        || state.gpu_adapters_open != look.gpu_adapters_open
        || state.gpu_index != stored_gpu_index
        || state.net_interfaces_open != look.net_interfaces_open
        || state.services_open != look.services_open
        || state.processes_all != look.processes_all
        || state.process_sort != sort_token
        || state.spark_span != span_token
        || state.spark_temps != look.spark_temps
    {
        state.light = stored_light;
        state.theme = theme_token.to_string();
        state.temp_unit = temp_unit_token.to_string();
        state.paused = !look.live;
        state.always_on_top = look.always_on_top;
        state.hud_mode = look.hud;
        state.hud_click_through = look.hud_click_through;
        state.hud_hide_taskbar = look.hud_hide_taskbar;
        state.hud_opacity = stored_opacity;
        state.hud_hover_brighten = look.hud_hover_brighten;
        state.hud_hide_temps = !look.hud_show_temps;
        state.hud_show_vram = look.hud_show_vram;
        state.hud_hide_net = !look.hud_show_net;
        state.hud_show_disk = look.hud_show_disk;
        state.hud_show_battery = look.hud_show_battery;
        state.hide_platform = !look.show_platform;
        state.hide_cpu = !look.show_cpu;
        state.hide_gpu = !look.show_gpu;
        state.hide_memory = !look.show_memory;
        state.hide_disks = !look.show_disks;
        state.collapse_secondary_disks = look.collapse_secondary_disks;
        state.secondary_disks_open = look.secondary_disks_open;
        state.hide_network = !look.show_network;
        state.hide_battery = !look.show_battery;
        state.hide_services = !look.show_services;
        state.hide_processes = !look.show_processes;
        state.auto_fit_height = look.auto_fit_height;
        state.tray_flyout = look.tray_flyout;
        state.flyout_keep_open = !look.flyout_dismiss_on_blur;
        state.cpu_cores_open = look.cpu_cores_open;
        state.gpu_adapters_open = look.gpu_adapters_open;
        state.gpu_index = stored_gpu_index;
        state.net_interfaces_open = look.net_interfaces_open;
        state.services_open = look.services_open;
        state.processes_all = look.processes_all;
        state.process_sort = sort_token.to_string();
        state.spark_span = span_token.to_string();
        state.spark_temps = look.spark_temps;
        true
    } else {
        false
    }
}

/// Remembers the theme, live state, always-on-top pin, HUD mode, HUD overlay
/// and segment options, compact panel expansion state, GPU selection,
/// sparkline span/mode, and Top Processes sort order.
#[allow(dead_code)]
pub fn remember_window_look(look: WindowLook) {
    let mut state = window_state();
    if apply_window_look(&mut state, look) {
        remember_window_state(&state);
    }
}

/// Mountpoint keys of compact Disk cards that were left expanded in ``window.json``.
#[allow(dead_code)]
pub fn expanded_disks() -> Vec<String> {
    normalise_expanded_disks(&window_state().disks_open)
}

#[allow(dead_code)]
fn apply_expanded_disks(state: &mut WindowState, keys: &[String]) -> bool {
    let normalised = normalise_expanded_disks(keys);
    if state.disks_open != normalised {
        state.disks_open = normalised;
        true
    } else {
        false
    }
}

/// Persists the list of expanded compact Disk card mountpoint keys in ``window.json``.
#[allow(dead_code)]
pub fn remember_expanded_disks(keys: &[String]) {
    let mut state = window_state();
    if apply_expanded_disks(&mut state, keys) {
        remember_window_state(&state);
    }
}

/// Tray and global shortcut preferences remembered in ``window.json``.
#[allow(dead_code)]
pub fn desktop_prefs() -> DesktopPrefs {
    let state = window_state();
    DesktopPrefs {
        tray_meter: state.tray_meter,
        tray_single_click: state.tray_single_click,
        hotkey: state.hotkey,
        click_through_hotkey: state.click_through_hotkey,
    }
}

/// Persists the tray meter, single-click toggle, and global shortcut
/// preferences in ``window.json``.
#[allow(dead_code)]
pub fn remember_desktop_prefs(prefs: &DesktopPrefs) {
    let mut state = window_state();
    if state.tray_meter != prefs.tray_meter
        || state.tray_single_click != prefs.tray_single_click
        || state.hotkey != prefs.hotkey
        || state.click_through_hotkey != prefs.click_through_hotkey
    {
        state.tray_meter = prefs.tray_meter;
        state.tray_single_click = prefs.tray_single_click;
        state.hotkey = prefs.hotkey.clone();
        state.click_through_hotkey = prefs.click_through_hotkey.clone();
        remember_window_state(&state);
    }
}

/// Update preferences remembered in ``window.json``.
pub fn update_prefs() -> UpdatePrefs {
    let state = window_state();
    UpdatePrefs {
        check_on_launch: !state.no_update_check,
        skipped_version: UpdatePrefs::normalise_version(&state.skipped_update),
    }
}

/// Persists update check and skipped-version preferences in ``window.json``.
pub fn remember_update_prefs(prefs: &UpdatePrefs) {
    let mut state = window_state();
    let no_check = !prefs.check_on_launch;
    let skipped = prefs
        .skipped_version
        .as_deref()
        .and_then(UpdatePrefs::normalise_version)
        .unwrap_or_default();
    if state.no_update_check != no_check || state.skipped_update != skipped {
        state.no_update_check = no_check;
        state.skipped_update = skipped;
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
            services_open: true,
            processes_all: true,
            ..WindowState::default()
        };
        let json = serde_json::to_string(&state).unwrap();
        let back: WindowState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.place, None);
        assert_eq!(back.full, Some(full));
        assert_eq!(back.settings, Some(settings));
        assert!(back.services_open);
        assert!(back.processes_all);
        assert!(back.light && back.paused);
        // Dark and live are what a file that says nothing means.
        let quiet: WindowState = serde_json::from_str(r#"{"port":1}"#).unwrap();
        assert!(!quiet.light && !quiet.paused);
        assert!(!quiet.always_on_top && !quiet.hud_mode && !quiet.tray_meter);
        assert!(quiet.hotkey.is_empty());
        assert!(quiet.hud.is_none());

        // HUD placement and desktop preferences round-trip cleanly.
        let hud = WindowPlace {
            x: 120,
            y: 12,
            width: 540,
            height: 36,
            maximized: false,
        };
        let rich = WindowState {
            port: 4712,
            hud: Some(hud),
            always_on_top: true,
            hud_mode: true,
            hud_click_through: true,
            hud_hide_temps: true,
            hud_hide_net: true,
            hud_show_disk: true,
            tray_meter: true,
            hotkey: "Ctrl+Shift+V".into(),
            ..WindowState::default()
        };
        let back: WindowState =
            serde_json::from_str(&serde_json::to_string(&rich).unwrap()).unwrap();
        assert_eq!(back.hud, Some(hud));
        assert!(back.always_on_top && back.hud_mode && back.tray_meter);
        assert!(
            back.hud_click_through
                && back.hud_hide_temps
                && back.hud_hide_net
                && back.hud_show_disk
        );
        assert_eq!(back.hotkey, "Ctrl+Shift+V");

        let with_bom =
            super::parse_window_state("\u{feff}{\"port\":4712,\"hotkey\":\"Ctrl+Alt+V\"}")
                .expect("BOM window.json parses");
        assert_eq!(with_bom.port, 4712);
        assert_eq!(with_bom.hotkey, "Ctrl+Alt+V");
    }

    #[test]
    fn partial_settings_fill_in_defaults() {
        let s: Settings = serde_json::from_str(r#"{"port_number": 4700}"#).unwrap();
        assert_eq!(s.port_number, 4700);
        assert_eq!(s.address, super::DEFAULT_ADDRESS);
        assert_eq!(s.max_ws_connections, super::DEFAULT_MAX_WS_CONNECTIONS);
        assert!(s.probes.is_empty());
    }

    #[test]
    fn fresh_install_defaults_to_empty_probes_while_existing_probes_are_preserved() {
        let dir = scratch("empty-default-probes");
        let (fresh, _) = load_settings_at(&dir);
        assert!(fresh.probes.is_empty());
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["probes"], serde_json::json!([]));

        // Existing probes in settings.json stay untouched on subsequent loads.
        fs::write(
            dir.join("settings.json"),
            r#"{"probes":[{"name":"API","url":"https://api.example.com/health"}]}"#,
        )
        .unwrap();
        let (existing, _) = load_settings_at(&dir);
        assert_eq!(existing.probes.len(), 1);
        assert_eq!(existing.probes[0].name, "API");
        assert_eq!(existing.probes[0].url, "https://api.example.com/health");

        let _ = fs::remove_dir_all(&dir);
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
        assert!(
            bad(|s| {
                s.probes.push(super::Probe {
                    name: "Bad".into(),
                    url: "ftp://x".into(),
                    expected_status: None,
                });
            })
            .contains("http")
        );
        assert!(bad(|s| s.probe_timeout = 120.5).contains("timeout"));
        assert!(bad(|s| s.probe_timeout = f64::NAN).contains("timeout"));
        assert!(bad(|s| s.usage_thresholds.cpu.warning = 95.0).contains("CPU warning threshold"));
        assert!(bad(|s| s.usage_thresholds.gpu.critical = 100.1).contains("GPU warning threshold"));
        assert!(
            bad(|s| s.usage_thresholds.memory.warning = 0.0).contains("memory warning threshold")
        );
        assert!(bad(|s| s.temp_thresholds.cpu.warning = 95.0).contains("CPU temperature warning"));
        assert!(bad(|s| s.temp_thresholds.disk.critical = 200.0).contains("disk temperature"));
        assert!(bad(|s| s.alerts.sustain_seconds = 0).contains("sustain"));
        assert!(bad(|s| s.alerts.cooldown_seconds = 90_000).contains("cooldown"));
        assert!(bad(|s| s.alerts.webhook_url = "ftp://example.com".into()).contains("webhook"));
        assert!(bad(|s| s.alerts.webhook_format = "pagerduty".into()).contains("webhook format"));
        assert!(
            bad(|s| s.alerts.webhook_authorization = "Bearer bad\r\nX-Injected: 1".into())
                .contains("authorisation")
        );
        assert!(
            bad(|s| s.alerts.webhook_authorization = "Bearer bad\n".into())
                .contains("authorisation")
        );
        assert!(
            bad(|s| s.alerts.webhook_authorization = "x".repeat(super::MAX_WEBHOOK_AUTH_LEN + 1))
                .contains("authorisation")
        );
    }

    #[test]
    fn alert_rules_and_webhook_authorization_merge_validate_sanitise_and_redact() {
        let defaults = Settings::default();
        assert_eq!(defaults.alerts.rules, super::AlertRules::default());
        assert!(defaults.alerts.rules.any_probe_enabled());
        assert!(defaults.alerts.webhook_authorization.is_empty());

        // Legacy settings.json without rules or webhook_authorization defaults safely.
        let legacy =
            parse_settings(r#"{"alerts":{"enabled":true,"webhook_format":"ntfy"}}"#).unwrap();
        assert_eq!(legacy.alerts.rules, super::AlertRules::default());
        assert!(legacy.alerts.webhook_authorization.is_empty());

        // Hand-edited invalid webhook_authorization is cleared without panicking.
        let bad_manual = parse_settings(
            r#"{"alerts":{"webhook_authorization":"Bearer bad\r\nheader","rules":{"swap":false,"probe_tls":false}}}"#,
        )
        .unwrap();
        assert!(bad_manual.alerts.webhook_authorization.is_empty());
        assert!(!bad_manual.alerts.rules.swap);
        assert!(!bad_manual.alerts.rules.probe_tls);
        assert!(bad_manual.alerts.rules.cpu);

        // Partial merge preserves untouched rules and webhook_authorization.
        let with_auth = defaults
            .merged(&serde_json::json!({
                "alerts": {
                    "webhook_authorization": "  Bearer tk_secret_123  ",
                    "rules": { "swap": false, "disk_growth": false }
                }
            }))
            .unwrap();
        assert_eq!(
            with_auth.alerts.webhook_authorization,
            "Bearer tk_secret_123"
        );
        assert!(!with_auth.alerts.rules.swap);
        assert!(!with_auth.alerts.rules.disk_growth);
        assert!(with_auth.alerts.rules.cpu);
        assert!(with_auth.validate().is_ok());

        let updated_rule = with_auth
            .merged(&serde_json::json!({
                "alerts": { "rules": { "probe": false } }
            }))
            .unwrap();
        assert_eq!(
            updated_rule.alerts.webhook_authorization,
            "Bearer tk_secret_123"
        );
        assert!(!updated_rule.alerts.rules.swap);
        assert!(!updated_rule.alerts.rules.disk_growth);
        assert!(!updated_rule.alerts.rules.probe);
        assert!(updated_rule.alerts.rules.probe_slow);

        // Unknown key under alerts.rules is rejected cleanly.
        assert!(
            defaults
                .merged(&serde_json::json!({ "alerts": { "rules": { "bogus": false } } }))
                .is_err()
        );
        // Trailing newline is preserved through merged() so validate() rejects it.
        let trailing_nl = defaults
            .merged(&serde_json::json!({
                "alerts": { "webhook_authorization": "Bearer tk_secret\n" }
            }))
            .unwrap();
        assert!(trailing_nl.validate().is_err());

        // Debug redacts webhook_authorization on both AlertSettings and Settings.
        let debug_alert = format!("{:?}", with_auth.alerts);
        let debug_settings = format!("{:?}", with_auth);
        assert!(!debug_alert.contains("tk_secret_123"));
        assert!(!debug_settings.contains("tk_secret_123"));
        assert!(debug_alert.contains("<redacted>"));
    }

    #[test]
    fn expected_status_parses_matches_deserialises_and_validates() {
        use super::{
            MAX_EXPECTED_STATUS_ITEMS, MAX_EXPECTED_STATUS_LEN, Probe, StatusRange,
            matches_expected_status, parse_expected_status,
        };

        // Empty / omitted defaults to 200..=399.
        assert_eq!(parse_expected_status("").unwrap(), vec![]);
        assert_eq!(parse_expected_status("   ").unwrap(), vec![]);
        assert!(matches_expected_status(200, None));
        assert!(matches_expected_status(302, Some("")));
        assert!(!matches_expected_status(401, None));
        assert!(!matches_expected_status(500, None));

        // Exact codes, lists, ranges, and class shorthands.
        assert_eq!(
            parse_expected_status("200").unwrap(),
            vec![StatusRange {
                start: 200,
                end: 200
            }]
        );
        assert_eq!(
            parse_expected_status("200, 204, 200-299, 4xx, 3XX").unwrap(),
            vec![
                StatusRange {
                    start: 200,
                    end: 200
                },
                StatusRange {
                    start: 204,
                    end: 204
                },
                StatusRange {
                    start: 200,
                    end: 299
                },
                StatusRange {
                    start: 400,
                    end: 499
                },
                StatusRange {
                    start: 300,
                    end: 399
                },
            ]
        );
        assert!(matches_expected_status(204, Some("200, 204")));
        assert!(!matches_expected_status(302, Some("200, 204")));
        assert!(matches_expected_status(401, Some("200-299, 401")));
        assert!(!matches_expected_status(403, Some("200-299, 401")));
        assert!(matches_expected_status(299, Some("2xx")));
        assert!(!matches_expected_status(300, Some("2xx")));

        // Invalid specs (including newlines, tabs, non-ASCII spaces, overlong padding)
        // return clear errors and fall back safely to 200..=399 in matcher.
        let overlong = format!("200,{}204", " ".repeat(MAX_EXPECTED_STATUS_LEN));
        for bad in [
            "99",
            "600",
            "0200",
            "+200",
            "200-199",
            "200-250-300",
            "0xx",
            "6xx",
            "200,",
            ",200",
            "200,,204",
            "ok",
            "200\n",
            "200,\n204",
            "200\r\n-\r\n299",
            "200,\t204",
            "200,\u{00A0}204",
            overlong.as_str(),
        ] {
            assert!(parse_expected_status(bad).is_err(), "{bad:?} should fail");
            assert!(matches_expected_status(200, Some(bad)));
            assert!(!matches_expected_status(500, Some(bad)));
        }
        assert!(
            parse_expected_status(&overlong)
                .unwrap_err()
                .contains(&MAX_EXPECTED_STATUS_LEN.to_string())
        );

        let too_many = (0..=MAX_EXPECTED_STATUS_ITEMS)
            .map(|i| (200 + i).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        assert!(
            parse_expected_status(&too_many)
                .unwrap_err()
                .contains(&format!("at most {MAX_EXPECTED_STATUS_ITEMS}"))
        );
        // Upfront cap check triggers even when an earlier token is also invalid.
        let too_many_with_bad = format!(
            "999, {}",
            (0..MAX_EXPECTED_STATUS_ITEMS)
                .map(|i| (200 + i).to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(
            parse_expected_status(&too_many_with_bad)
                .unwrap_err()
                .contains(&format!("at most {MAX_EXPECTED_STATUS_ITEMS}"))
        );

        // Forgiving JSON deserialisation accepts omitted, null, empty array, string,
        // integer, or non-empty array, and omits expected_status when unset on serialisation.
        let parsed = parse_settings(
            r#"{"probes":[
                {"name":"Default","url":"https://a.example"},
                {"name":"Null","url":"https://n.example","expected_status":null},
                {"name":"EmptyArr","url":"https://e.example","expected_status":[]},
                {"name":"Int","url":"https://b.example","expected_status":204},
                {"name":"Arr","url":"https://c.example","expected_status":[200,"300-399"]},
                {"name":"Blank","url":"https://d.example","expected_status":"   "}
            ]}"#,
        )
        .unwrap();
        assert_eq!(parsed.probes[0].expected_status, None);
        assert_eq!(parsed.probes[1].expected_status, None);
        assert_eq!(parsed.probes[2].expected_status, None);
        assert_eq!(parsed.probes[3].expected_status.as_deref(), Some("204"));
        assert_eq!(
            parsed.probes[4].expected_status.as_deref(),
            Some("200, 300-399")
        );
        assert_eq!(parsed.probes[5].expected_status, None);
        assert!(parsed.validate().is_ok());

        // Malformed array items, negative/float numbers, and non-string/number shapes fail cleanly.
        for bad_json in [
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":[""]}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":["   "]}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":["",""]}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":[200,""]}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":-200}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":200.5}]}"#,
            r#"{"probes":[{"name":"A","url":"https://a.example","expected_status":true}]}"#,
        ] {
            assert!(
                parse_settings(bad_json).is_err(),
                "{bad_json} should fail deserialisation"
            );
        }

        // Settings::merged rejects unknown probe keys and non-array probes on API updates.
        assert!(
            Settings::default()
                .merged(&serde_json::json!({
                    "probes": [{ "name": "A", "url": "https://a.example", "expectedStatus": "200" }]
                }))
                .is_err()
        );
        assert!(
            Settings::default()
                .merged(&serde_json::json!({ "probes": "not-an-array" }))
                .is_err()
        );

        let serialised = serde_json::to_string(&parsed.probes[0]).unwrap();
        assert!(!serialised.contains("expected_status"));

        // Settings::validate rejects expected_status on tcp:// probes, newlines, and invalid specs.
        let mut tcp_bad = Settings::default();
        tcp_bad.probes.push(Probe {
            name: "DB".into(),
            url: "tcp://127.0.0.1:5432".into(),
            expected_status: Some("200".into()),
        });
        assert!(tcp_bad.validate().unwrap_err().contains("http://"));

        let mut nl_bad = Settings::default();
        nl_bad.probes.push(Probe {
            name: "API".into(),
            url: "https://api.example".into(),
            expected_status: Some("200\n".into()),
        });
        assert!(nl_bad.validate().is_err());

        let mut spec_bad = Settings::default();
        spec_bad.probes.push(Probe {
            name: "API".into(),
            url: "https://api.example".into(),
            expected_status: Some("600".into()),
        });
        assert!(spec_bad.validate().unwrap_err().contains("expected status"));
    }

    #[test]
    fn temp_thresholds_and_alerts_merge_partially_and_sanitise_manual_files() {
        let manual = parse_settings(
            r#"{
                "temp_thresholds": {"cpu": {"warning": 70}, "disk": {"warning": 80, "critical": 60}},
                "alerts": {"sustain_seconds": 0, "cooldown_seconds": 999999, "webhook_format": "BAD", "webhook_url": "  https://ntfy.sh/test  "}
            }"#,
        )
        .unwrap();
        assert_eq!(manual.temp_thresholds.cpu.warning, 70.0);
        assert_eq!(manual.temp_thresholds.cpu.critical, 90.0);
        assert_eq!(manual.temp_thresholds.disk.warning, 55.0);
        assert_eq!(manual.alerts.sustain_seconds, super::MIN_ALERT_SUSTAIN_SECS);
        assert_eq!(
            manual.alerts.cooldown_seconds,
            super::MAX_ALERT_COOLDOWN_SECS
        );
        assert_eq!(manual.alerts.webhook_format, "auto");
        assert_eq!(manual.alerts.webhook_url, "https://ntfy.sh/test");

        let merged = manual
            .merged(&serde_json::json!({
                "temp_thresholds": { "gpu": { "warning": 78.0 } },
                "alerts": { "webhook_format": "NTFY", "sustain_seconds": 15 }
            }))
            .unwrap();
        assert_eq!(merged.temp_thresholds.cpu.warning, 70.0);
        assert_eq!(merged.temp_thresholds.gpu.warning, 78.0);
        assert_eq!(merged.temp_thresholds.gpu.critical, 92.0);
        assert_eq!(merged.alerts.webhook_url, "https://ntfy.sh/test");
        assert_eq!(merged.alerts.webhook_format, "ntfy");
        assert_eq!(merged.alerts.sustain_seconds, 15);
        assert!(merged.validate().is_ok());

        // Unknown nested keys are rejected on API updates.
        assert!(
            manual
                .merged(&serde_json::json!({ "alerts": { "unknown_key": true } }))
                .is_err()
        );
        assert!(
            manual
                .merged(&serde_json::json!({ "temp_thresholds": { "cpu": { "warn": 70 } } }))
                .is_err()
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

        let temps = super::TempThresholds::default();
        assert_eq!(temps.cpu.band(74.9), UsageBand::Normal);
        assert_eq!(temps.cpu.band(75.0), UsageBand::Warning);
        assert_eq!(temps.cpu.band(89.9), UsageBand::Warning);
        assert_eq!(temps.cpu.band(90.0), UsageBand::Critical);
        assert_eq!(temps.disk.band(54.9), UsageBand::Normal);
        assert_eq!(temps.disk.band(55.0), UsageBand::Warning);
        assert_eq!(temps.disk.band(65.0), UsageBand::Critical);
        assert_eq!(temps.gpu.band(f64::NAN), UsageBand::Normal);
        assert_eq!(temps.gpu.band(f64::INFINITY), UsageBand::Normal);
    }

    #[test]
    fn validate_takes_web_addresses_in_any_letter_case() {
        let with_url = |url: &str| {
            let mut s = Settings::default();
            s.probes.push(super::Probe {
                name: "Site".into(),
                url: url.into(),
                expected_status: None,
            });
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
        assert!(super::is_probe_address("tcp://127.0.0.1:5432"));
        assert!(super::is_probe_address("TCP://[::1]:6379"));
        assert!(!super::is_probe_address("tcp://localhost:0"));
        assert!(!super::is_probe_address("tcp://localhost"));
        assert!(!super::is_probe_address("tcp://localhost:5432/path"));
        assert_eq!(
            super::parse_tcp_target("tcp://db.internal:5432"),
            Some(("db.internal".into(), 5432))
        );
        assert_eq!(
            super::parse_tcp_target("tcp://[::1]:6379"),
            Some(("::1".into(), 6379))
        );

        let mut token_settings = Settings {
            api_token: "secret-token-123".into(),
            ..Settings::default()
        };
        assert!(token_settings.validate().is_ok());
        token_settings.api_token = "bad token".into();
        assert!(token_settings.validate().is_err());
        token_settings.api_token = "bad;token".into();
        assert!(token_settings.validate().is_err());
        token_settings.api_token = "a".repeat(super::MAX_API_TOKEN_LEN + 1);
        assert!(token_settings.validate().is_err());

        // RFC 6265 cookie-unsafe characters are rejected by validate() and sanitised on load.
        for bad in ["has\"quote", "has,comma", "has\\slash", "has;semi"] {
            token_settings.api_token = bad.into();
            assert!(token_settings.validate().is_err(), "{bad}");
            let parsed = super::parse_settings(&format!(
                r#"{{"api_token":"{}"}}"#,
                bad.replace('\\', "\\\\").replace('"', "\\\"")
            ))
            .unwrap();
            assert_eq!(parsed.api_token, "");
        }
        let trimmed = super::parse_settings(r#"{"api_token":"  valid-token_99  "}"#).unwrap();
        assert_eq!(trimmed.api_token, "valid-token_99");
        // Debug redacts secrets.
        let dbg = format!("{trimmed:?}");
        assert!(!dbg.contains("valid-token_99"));
        assert!(dbg.contains("<redacted>"));

        // Malformed bracketed IPv6 TCP targets are rejected.
        assert_eq!(super::parse_tcp_target("tcp://[foo[bar]:80"), None);
        assert_eq!(
            super::parse_tcp_target("tcp://[::1]:5432"),
            Some(("::1".into(), 5432))
        );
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

    #[test]
    fn update_prefs_normalise_and_round_trip_in_window_state() {
        use super::UpdatePrefs;

        assert_eq!(
            UpdatePrefs::normalise_version("  v1.3.0  "),
            Some("1.3.0".to_string())
        );
        assert_eq!(
            UpdatePrefs::normalise_version("V2.0.1"),
            Some("2.0.1".to_string())
        );
        assert_eq!(UpdatePrefs::normalise_version("   "), None);

        let prefs = UpdatePrefs {
            check_on_launch: false,
            skipped_version: Some("1.3.0".into()),
        };
        assert!(prefs.is_version_skipped("v1.3.0"));
        assert!(prefs.is_version_skipped("1.3.0"));
        assert!(!prefs.is_version_skipped("1.4.0"));

        let state = WindowState {
            no_update_check: !prefs.check_on_launch,
            skipped_update: prefs.skipped_version.clone().unwrap_or_default(),
            ..Default::default()
        };
        let encoded = serde_json::to_string(&state).unwrap();
        let decoded: WindowState = serde_json::from_str(&encoded).unwrap();
        assert!(decoded.no_update_check);
        assert_eq!(decoded.skipped_update, "1.3.0");

        // Default WindowState omits update keys to keep window.json compact.
        let empty = serde_json::to_string(&WindowState::default()).unwrap();
        assert!(!empty.contains("no_update_check"));
        assert!(!empty.contains("skipped_update"));
        assert!(!empty.contains("cpu_cores_open"));
        assert!(!empty.contains("net_interfaces_open"));

        let expanded = WindowState {
            cpu_cores_open: true,
            net_interfaces_open: true,
            ..Default::default()
        };
        let encoded_exp = serde_json::to_string(&expanded).unwrap();
        let decoded_exp: WindowState = serde_json::from_str(&encoded_exp).unwrap();
        assert!(decoded_exp.cpu_cores_open);
        assert!(decoded_exp.net_interfaces_open);
    }

    #[test]
    fn process_sort_round_trips_and_falls_back_on_unknown_values() {
        use super::ProcessSort;

        assert_eq!(ProcessSort::Cpu.as_str(), "");
        assert_eq!(ProcessSort::Gpu.as_str(), "gpu");
        assert_eq!(ProcessSort::Memory.as_str(), "memory");

        assert_eq!(ProcessSort::from_str_lossy(""), ProcessSort::Cpu);
        assert_eq!(ProcessSort::from_str_lossy("cpu"), ProcessSort::Cpu);
        assert_eq!(ProcessSort::from_str_lossy("CPU"), ProcessSort::Cpu);
        assert_eq!(ProcessSort::from_str_lossy("  GPU "), ProcessSort::Gpu);
        assert_eq!(ProcessSort::from_str_lossy("memory"), ProcessSort::Memory);
        assert_eq!(ProcessSort::from_str_lossy("MEM"), ProcessSort::Memory);
        assert_eq!(ProcessSort::from_str_lossy("future-sort"), ProcessSort::Cpu);

        // Default Cpu omits process_sort from window.json.
        let default_json = serde_json::to_string(&WindowState::default()).unwrap();
        assert!(!default_json.contains("process_sort"));

        // Non-default values serialise and round-trip cleanly.
        for sort in [ProcessSort::Gpu, ProcessSort::Memory] {
            let state = WindowState {
                process_sort: sort.as_str().to_string(),
                ..Default::default()
            };
            let encoded = serde_json::to_string(&state).unwrap();
            assert!(encoded.contains("process_sort"));
            let decoded = super::parse_window_state(&encoded).unwrap();
            assert_eq!(ProcessSort::from_str_lossy(&decoded.process_sort), sort);
        }

        // Legacy window.json without process_sort and unknown future tokens both fall back to Cpu.
        let legacy = super::parse_window_state("{}").unwrap();
        assert_eq!(
            ProcessSort::from_str_lossy(&legacy.process_sort),
            ProcessSort::Cpu
        );
        let unknown = super::parse_window_state(r#"{"process_sort":"disk"}"#).unwrap();
        assert_eq!(
            ProcessSort::from_str_lossy(&unknown.process_sort),
            ProcessSort::Cpu
        );
    }

    #[test]
    fn hud_overlay_prefs_clamp_omit_defaults_and_round_trip() {
        use super::{
            DEFAULT_HUD_OPACITY, HUD_OPACITY_MAX, HUD_OPACITY_MIN, HudPrefs, WindowLook,
            apply_window_look, clamp_hud_opacity, parse_window_state, window_look_from,
        };

        assert_eq!(clamp_hud_opacity(0), HUD_OPACITY_MIN);
        assert_eq!(clamp_hud_opacity(59), HUD_OPACITY_MIN);
        assert_eq!(clamp_hud_opacity(60), 60);
        assert_eq!(clamp_hud_opacity(85), 85);
        assert_eq!(clamp_hud_opacity(100), HUD_OPACITY_MAX);
        assert_eq!(clamp_hud_opacity(255), HUD_OPACITY_MAX);

        // Legacy window.json without Milestone 7 keys uses defaults cleanly.
        let legacy = parse_window_state(r#"{"port":4712,"hud_mode":true}"#).unwrap();
        let look = window_look_from(&legacy);
        assert_eq!(look.hud_opacity, DEFAULT_HUD_OPACITY);
        assert!(!look.hud_hide_taskbar);
        assert!(!look.hud_hover_brighten);
        assert!(!look.hud_show_vram);
        assert!(!look.hud_show_battery);
        assert!(legacy.click_through_hotkey.is_empty());

        // Default WindowLook serialises cleanly without emitting new keys.
        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        for omitted in [
            "hud_hide_taskbar",
            "hud_opacity",
            "hud_hover_brighten",
            "hud_show_vram",
            "hud_show_battery",
            "click_through_hotkey",
        ] {
            assert!(
                !default_json.contains(omitted),
                "default JSON unexpectedly contained {omitted}: {default_json}"
            );
        }

        // Custom HUD overlay preferences round-trip cleanly.
        let custom_prefs = HudPrefs {
            click_through: true,
            hide_taskbar: true,
            opacity: 75,
            hover_brighten: true,
            show_temps: false,
            show_vram: true,
            show_net: false,
            show_disk: true,
            show_battery: true,
        };
        let custom_look = WindowLook::default().with_hud_prefs(custom_prefs);
        assert_eq!(custom_look.hud_prefs(), custom_prefs);
        assert!(apply_window_look(&mut state, custom_look));
        assert!(!apply_window_look(&mut state, custom_look));
        state.click_through_hotkey = "Ctrl+Shift+X".into();

        let encoded = serde_json::to_string(&state).unwrap();
        let decoded = parse_window_state(&encoded).unwrap();
        assert_eq!(window_look_from(&decoded).hud_prefs(), custom_prefs);
        assert_eq!(decoded.click_through_hotkey, "Ctrl+Shift+X");

        // Hand-edited out-of-range hud_opacity values (including negative and
        // > 255 integers) clamp cleanly without discarding sibling window keys.
        let low = parse_window_state(r#"{"port":4712,"hud_opacity":0}"#).unwrap();
        assert_eq!(low.port, 4712);
        assert_eq!(window_look_from(&low).hud_opacity, HUD_OPACITY_MIN);
        let neg = parse_window_state(r#"{"port":4712,"hud_opacity":-15}"#).unwrap();
        assert_eq!(neg.port, 4712);
        assert_eq!(window_look_from(&neg).hud_opacity, HUD_OPACITY_MIN);
        let high = parse_window_state(r#"{"port":4712,"hud_opacity":500}"#).unwrap();
        assert_eq!(high.port, 4712);
        assert_eq!(window_look_from(&high).hud_opacity, HUD_OPACITY_MAX);

        // Returning opacity to 100 omits hud_opacity again.
        let mut back = decoded;
        assert!(apply_window_look(
            &mut back,
            WindowLook {
                hud_opacity: 250,
                ..custom_look
            }
        ));
        assert_eq!(back.hud_opacity, None);
    }

    #[test]
    fn telemetry_parity_and_sparkline_prefs_omit_defaults_clamp_and_round_trip() {
        use super::{
            MAX_EXPANDED_DISKS, SparkSpan, WindowLook, apply_expanded_disks, apply_window_look,
            normalise_expanded_disks, parse_window_state, window_look_from,
        };

        assert_eq!(SparkSpan::OneMinute.as_str(), "");
        assert_eq!(SparkSpan::FiveMinutes.as_str(), "5m");
        assert_eq!(SparkSpan::FifteenMinutes.as_str(), "15m");
        assert_eq!(SparkSpan::OneMinute.points(), 60);
        assert_eq!(SparkSpan::FiveMinutes.points(), 300);
        assert_eq!(SparkSpan::FifteenMinutes.points(), 900);

        assert_eq!(SparkSpan::from_str_lossy(""), SparkSpan::OneMinute);
        assert_eq!(SparkSpan::from_str_lossy("1m"), SparkSpan::OneMinute);
        assert_eq!(SparkSpan::from_str_lossy("  5M "), SparkSpan::FiveMinutes);
        assert_eq!(SparkSpan::from_str_lossy("15m"), SparkSpan::FifteenMinutes);
        assert_eq!(SparkSpan::from_str_lossy("30m"), SparkSpan::OneMinute);

        // Default WindowState emits none of the Milestone 8 keys.
        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        for omitted in [
            "gpu_adapters_open",
            "gpu_index",
            "disks_open",
            "spark_span",
            "spark_temps",
        ] {
            assert!(
                !default_json.contains(omitted),
                "default JSON unexpectedly contained {omitted}: {default_json}"
            );
        }

        // Custom Milestone 8 preferences round-trip cleanly.
        let custom = WindowLook {
            gpu_adapters_open: true,
            gpu_index: 2,
            spark_span: SparkSpan::FifteenMinutes,
            spark_temps: true,
            ..WindowLook::default()
        };
        assert!(apply_window_look(&mut state, custom));
        assert!(!apply_window_look(&mut state, custom));
        assert!(apply_expanded_disks(
            &mut state,
            &["  C:\\  ".into(), "".into(), "D:\\".into(), "C:\\".into(),]
        ));
        assert!(!apply_expanded_disks(
            &mut state,
            &["C:\\".into(), "D:\\".into()]
        ));

        let encoded = serde_json::to_string(&state).unwrap();
        let decoded = parse_window_state(&encoded).unwrap();
        let look = window_look_from(&decoded);
        assert!(look.gpu_adapters_open);
        assert_eq!(look.gpu_index, 2);
        assert_eq!(look.spark_span, SparkSpan::FifteenMinutes);
        assert!(look.spark_temps);
        assert_eq!(decoded.disks_open, vec!["C:\\", "D:\\"]);

        // Hand-edited out-of-range gpu_index values clamp without breaking window.json.
        let neg = parse_window_state(r#"{"port":4712,"gpu_index":-3}"#).unwrap();
        assert_eq!(neg.port, 4712);
        assert_eq!(window_look_from(&neg).gpu_index, 0);
        let zero = parse_window_state(r#"{"port":4712,"gpu_index":0}"#).unwrap();
        assert_eq!(zero.gpu_index, None);
        let huge = parse_window_state(r#"{"port":4712,"gpu_index":999}"#).unwrap();
        assert_eq!(window_look_from(&huge).gpu_index, 255);

        // Disk expansion list caps cleanly at MAX_EXPANDED_DISKS.
        let many: Vec<String> = (0..50).map(|i| format!("/mnt/d{i}")).collect();
        let capped = normalise_expanded_disks(&many);
        assert_eq!(capped.len(), MAX_EXPANDED_DISKS);
        assert_eq!(capped[0], "/mnt/d0");
        assert_eq!(capped[MAX_EXPANDED_DISKS - 1], "/mnt/d31");
    }

    #[test]
    fn compact_card_prefs_omit_defaults_and_round_trip() {
        use super::{
            CompactCardPrefs, WindowLook, apply_window_look, parse_window_state, window_look_from,
        };

        // Default WindowState emits none of the card-visibility / auto-fit keys.
        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        for omitted in [
            "hide_platform",
            "hide_cpu",
            "hide_gpu",
            "hide_memory",
            "hide_disks",
            "collapse_secondary_disks",
            "secondary_disks_open",
            "hide_network",
            "hide_battery",
            "hide_services",
            "hide_processes",
            "auto_fit_height",
        ] {
            assert!(
                !default_json.contains(omitted),
                "default JSON unexpectedly contained {omitted}: {default_json}"
            );
        }

        // Legacy window.json without card visibility keys defaults to all shown.
        let legacy = parse_window_state(r#"{"port":4712}"#).unwrap();
        assert_eq!(
            window_look_from(&legacy).card_prefs(),
            CompactCardPrefs::default()
        );
        assert!(CompactCardPrefs::default().has_any_visible_card());

        // Custom card visibility + auto-fit round-trips cleanly.
        let custom = CompactCardPrefs {
            show_platform: false,
            show_cpu: true,
            show_gpu: false,
            show_memory: true,
            show_disks: true,
            collapse_secondary_disks: true,
            show_network: false,
            show_battery: false,
            show_services: false,
            show_processes: false,
            auto_fit_height: true,
        };
        assert!(custom.has_any_visible_card());
        let custom_look = WindowLook {
            secondary_disks_open: true,
            ..WindowLook::default().with_card_prefs(custom)
        };
        assert!(apply_window_look(&mut state, custom_look));
        assert!(!apply_window_look(&mut state, custom_look));

        let encoded = serde_json::to_string(&state).unwrap();
        let decoded = parse_window_state(&encoded).unwrap();
        let look = window_look_from(&decoded);
        assert_eq!(look.card_prefs(), custom);
        assert!(look.secondary_disks_open);

        // Hiding every card is detectable cleanly.
        let all_hidden = CompactCardPrefs {
            show_platform: false,
            show_cpu: false,
            show_gpu: false,
            show_memory: false,
            show_disks: false,
            collapse_secondary_disks: false,
            show_network: false,
            show_battery: false,
            show_services: false,
            show_processes: false,
            auto_fit_height: false,
        };
        assert!(!all_hidden.has_any_visible_card());
    }

    #[test]
    fn tray_single_click_and_flyout_prefs_omit_defaults_and_round_trip() {
        use super::{
            FlyoutPrefs, WindowLook, apply_window_look, parse_window_state, window_look_from,
        };

        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        for omitted in ["tray_single_click", "tray_flyout", "flyout_keep_open"] {
            assert!(
                !default_json.contains(omitted),
                "default JSON unexpectedly contained {omitted}: {default_json}"
            );
        }

        // Legacy window.json defaults to flyout off and dismiss-on-blur on.
        let legacy = parse_window_state(r#"{"port":4712}"#).unwrap();
        assert!(!legacy.tray_single_click);
        assert_eq!(
            window_look_from(&legacy).flyout_prefs(),
            FlyoutPrefs::default()
        );
        assert!(!FlyoutPrefs::default().tray_flyout);
        assert!(FlyoutPrefs::default().dismiss_on_blur);

        // Enabling flyout with dismiss-on-blur on writes tray_flyout only.
        let flyout_default = FlyoutPrefs {
            tray_flyout: true,
            dismiss_on_blur: true,
        };
        let look = WindowLook::default().with_flyout_prefs(flyout_default);
        assert!(apply_window_look(&mut state, look));
        assert!(!apply_window_look(&mut state, look));
        let encoded_default_blur = serde_json::to_string(&state).unwrap();
        assert!(encoded_default_blur.contains("tray_flyout"));
        assert!(!encoded_default_blur.contains("flyout_keep_open"));

        // Turning dismiss-on-blur off and enabling single-click tray toggle round-trips.
        let keep_open = FlyoutPrefs {
            tray_flyout: true,
            dismiss_on_blur: false,
        };
        assert!(apply_window_look(
            &mut state,
            look.with_flyout_prefs(keep_open)
        ));
        state.tray_single_click = true;
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(encoded.contains("flyout_keep_open"));
        assert!(encoded.contains("tray_single_click"));
        let decoded = parse_window_state(&encoded).unwrap();
        assert!(decoded.tray_single_click);
        assert_eq!(window_look_from(&decoded).flyout_prefs(), keep_open);
    }

    #[test]
    fn theme_mode_migrates_legacy_light_omits_dark_and_round_trips_auto() {
        use super::{
            ThemeMode, WindowLook, apply_window_look, parse_window_state, window_look_from,
        };

        assert_eq!(ThemeMode::Dark.next(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.next(), ThemeMode::Auto);
        assert_eq!(ThemeMode::Auto.next(), ThemeMode::Dark);
        assert!(ThemeMode::Dark.resolve(false));
        assert!(!ThemeMode::Light.resolve(true));
        assert!(ThemeMode::Auto.resolve(true));
        assert!(!ThemeMode::Auto.resolve(false));
        assert_eq!(ThemeMode::from_str_lossy("auto"), ThemeMode::Auto);
        assert_eq!(ThemeMode::from_str_lossy("SYSTEM"), ThemeMode::Auto);
        assert_eq!(ThemeMode::from_str_lossy("Light"), ThemeMode::Light);
        assert_eq!(ThemeMode::from_str_lossy("unknown"), ThemeMode::Dark);

        // Default Dark omits both `light` and `theme`.
        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        assert!(!default_json.contains("light"));
        assert!(!default_json.contains("theme"));

        // Legacy v1.9.0 window.json with only `light: true` migrates to Light.
        let legacy_light = parse_window_state(r#"{"port":4712,"light":true}"#).unwrap();
        assert_eq!(window_look_from(&legacy_light).theme, ThemeMode::Light);

        // Saving Auto writes `"theme":"auto"` and omits `light`.
        let auto_look = WindowLook {
            theme: ThemeMode::Auto,
            ..WindowLook::default()
        };
        assert!(apply_window_look(&mut state, auto_look));
        assert!(!apply_window_look(&mut state, auto_look));
        let encoded_auto = serde_json::to_string(&state).unwrap();
        assert!(encoded_auto.contains(r#""theme":"auto""#));
        assert!(!encoded_auto.contains("light"));
        assert_eq!(
            window_look_from(&parse_window_state(&encoded_auto).unwrap()).theme,
            ThemeMode::Auto
        );

        // Saving Light writes both `light: true` and `"theme":"light"`.
        let light_look = WindowLook {
            theme: ThemeMode::Light,
            ..WindowLook::default()
        };
        assert!(apply_window_look(&mut state, light_look));
        let encoded_light = serde_json::to_string(&state).unwrap();
        assert!(encoded_light.contains(r#""light":true"#));
        assert!(encoded_light.contains(r#""theme":"light""#));
        assert_eq!(
            window_look_from(&parse_window_state(&encoded_light).unwrap()).theme,
            ThemeMode::Light
        );
    }

    #[test]
    fn temp_unit_converts_formats_omits_celsius_and_round_trips_fahrenheit() {
        use super::{
            TempUnit, WindowLook, apply_window_look, parse_window_state, window_look_from,
        };

        assert_eq!(TempUnit::default(), TempUnit::Celsius);
        assert_eq!(TempUnit::Celsius.toggle(), TempUnit::Fahrenheit);
        assert_eq!(TempUnit::Fahrenheit.toggle(), TempUnit::Celsius);
        assert_eq!(TempUnit::Celsius.symbol(), "°C");
        assert_eq!(TempUnit::Fahrenheit.symbol(), "°F");
        assert_eq!(TempUnit::Celsius.wire_name(), "c");
        assert_eq!(TempUnit::Fahrenheit.wire_name(), "f");
        assert!((TempUnit::Fahrenheit.convert(0.0) - 32.0).abs() < 1e-9);
        assert!((TempUnit::Fahrenheit.convert(100.0) - 212.0).abs() < 1e-9);
        assert!((TempUnit::Fahrenheit.convert(-40.0) - (-40.0)).abs() < 1e-9);
        assert_eq!(TempUnit::Celsius.format_whole(54.0), "54 °C");
        assert_eq!(TempUnit::Fahrenheit.format_whole(54.0), "129 °F");
        assert_eq!(TempUnit::Celsius.format_compact(47.2), "47°C");
        assert_eq!(TempUnit::Fahrenheit.format_compact(47.2), "117°F");
        assert_eq!(TempUnit::from_str_lossy("f"), TempUnit::Fahrenheit);
        assert_eq!(TempUnit::from_str_lossy("Fahrenheit"), TempUnit::Fahrenheit);
        assert_eq!(TempUnit::from_str_lossy("°F"), TempUnit::Fahrenheit);
        assert_eq!(TempUnit::from_str_lossy("c"), TempUnit::Celsius);
        assert_eq!(TempUnit::from_str_lossy("unknown"), TempUnit::Celsius);

        // Default Celsius omits `temp_unit` from window.json.
        let mut state = WindowState::default();
        assert!(!apply_window_look(&mut state, WindowLook::default()));
        let default_json = serde_json::to_string(&state).unwrap();
        assert!(!default_json.contains("temp_unit"));

        // Saving Fahrenheit persists `"temp_unit":"f"` and round-trips cleanly.
        let fahrenheit_look = WindowLook {
            temp_unit: TempUnit::Fahrenheit,
            ..WindowLook::default()
        };
        assert!(apply_window_look(&mut state, fahrenheit_look));
        assert!(!apply_window_look(&mut state, fahrenheit_look));
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(encoded.contains(r#""temp_unit":"f""#));
        assert_eq!(
            window_look_from(&parse_window_state(&encoded).unwrap()).temp_unit,
            TempUnit::Fahrenheit
        );
    }
}
