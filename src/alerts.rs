//! Sustained-breach alert engine, in-memory incident timeline, and
//! notification dispatchers (Windows tray + async webhooks).
//!
//! Evaluation runs once per post-seed sampler tick against the already-collected
//! ``Snapshot`` (zero extra syscalls and zero disk writes) and after each
//! service probe cycle. Incidents live in a bounded in-memory ring of
//! ``CAPACITY`` entries served by ``GET /events``.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, watch};

use crate::config::{AlertSettings, TempThresholds, UsageThresholds, is_web_address};
use crate::metrics::round1;
use crate::server::probes::ProbeResult;
use crate::snapshot::{DiskInfo, Gpu, Snapshot};

/// Maximum number of incidents retained in memory.
pub const CAPACITY: usize = 100;

/// Recovery hysteresis below warning so values oscillating around a threshold
/// don't flap open and closed on every tick.
const UTIL_HYSTERESIS: f64 = 5.0;
const TEMP_HYSTERESIS: f64 = 3.0;
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);
/// Cap on concurrent outbound webhook POST tasks so a slow endpoint or zero
/// cooldown cannot accumulate unbounded background tasks.
const MAX_CONCURRENT_WEBHOOKS: usize = 8;

/// Read-only archive/image filesystems whose capacity is permanently 100% and
/// must never trigger disk-full alerts (matches compact/web disk filtering).
const READONLY_IMAGE_FS: &[&str] = &["squashfs", "iso9660", "udf", "erofs"];

/// Severity of an open or historical incident.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertSeverity {
    Warning,
    Critical,
}

impl AlertSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// Overall worst active alert level across the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum AlertLevel {
    #[default]
    Ok = 0,
    Warning = 1,
    Critical = 2,
}

impl AlertLevel {
    pub fn from_u8(raw: u8) -> Self {
        match raw {
            2 => Self::Critical,
            1 => Self::Warning,
            _ => Self::Ok,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// Snapshot of the worst active alert level and active count, watched by the
/// Windows system tray for badge/menu updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlertStateSummary {
    pub level: AlertLevel,
    pub active_count: usize,
}

/// One of the top processes recorded at the moment an incident opened.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IncidentProcess {
    pub pid: u32,
    pub name: String,
    pub value: f64,
    pub unit: &'static str,
}

/// A single active or resolved alert incident stored in memory.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Incident {
    pub id: u64,
    pub metric: String,
    pub target: String,
    pub severity: AlertSeverity,
    pub active: bool,
    pub started_ms: u64,
    pub resolved_ms: Option<u64>,
    pub peak: f64,
    pub threshold: f64,
    pub unit: String,
    pub message: String,
    pub top_processes: Vec<IncidentProcess>,
}

/// Wire response for ``GET /events``.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventsResponse {
    /// Collector wall-clock time (Unix ms) when the response was built, so
    /// dashboards can compensate for browser/host clock skew.
    pub now_ms: u64,
    pub active_count: usize,
    pub severity: &'static str,
    pub events: Vec<Incident>,
}

/// Category of an outbound alert notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationKind {
    Warning,
    Critical,
    Resolved,
    Test,
}

impl NotificationKind {
    fn event_name(self) -> &'static str {
        match self {
            Self::Warning | Self::Critical => "alert",
            Self::Resolved => "resolved",
            Self::Test => "test",
        }
    }

    fn severity_name(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Critical => "critical",
            Self::Resolved => "resolved",
            Self::Test => "info",
        }
    }
}

/// Notification produced when an incident opens, escalates, resolves, or is
/// explicitly tested from Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertNotification {
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub metric: String,
    pub target: String,
    pub value: f64,
    pub threshold: f64,
    pub unit: String,
    pub top_processes: Vec<IncidentProcess>,
    pub timestamp_ms: u64,
}

/// Optional overrides sent by Settings when clicking "Send test" before
/// saving changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TestAlertRequest {
    pub desktop_notifications: Option<bool>,
    pub webhook_url: Option<String>,
    pub webhook_format: Option<String>,
}

/// Distinguishes client validation failures (HTTP 400) from upstream webhook
/// transport or HTTP errors (HTTP 502).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertTestError {
    Invalid(String),
    Delivery(String),
}

type DesktopSink = Arc<dyn Fn(&AlertNotification) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RuleKey {
    metric: &'static str,
    target: String,
}

#[derive(Clone, Debug, Default)]
struct RuleState {
    breach_since_mono_ms: Option<u64>,
    active_incident_id: Option<u64>,
    active_severity: Option<AlertSeverity>,
    notified_active: bool,
    last_notified_mono_ms: Option<u64>,
    /// Human-readable label preserved for resolved notifications if a sensor
    /// or mount disappears while active.
    last_subject: String,
    last_display_target: String,
}

struct AlertConfig {
    usage: UsageThresholds,
    temp: TempThresholds,
    alerts: AlertSettings,
}

struct EngineInner {
    config: AlertConfig,
    next_id: u64,
    rules: HashMap<RuleKey, RuleState>,
    ring: VecDeque<Incident>,
    last_probe_mono_ms: Option<u64>,
}

/// Thread-safe sustained-breach alert engine and bounded incident store.
pub struct AlertEngine {
    inner: Mutex<EngineInner>,
    started: Instant,
    level: AtomicU8,
    state_tx: watch::Sender<AlertStateSummary>,
    desktop_sink: Mutex<Option<DesktopSink>>,
    /// Built lazily on the first webhook delivery with redirects disabled so
    /// hosts without a webhook pay zero HTTP client setup or pool overhead.
    webhook_client: OnceLock<Option<reqwest::Client>>,
    webhook_permits: Arc<Semaphore>,
    hostname: String,
}

impl AlertEngine {
    pub fn new(usage: UsageThresholds, temp: TempThresholds, alerts: AlertSettings) -> Self {
        let hostname = sysinfo::System::host_name()
            .ok()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "this host".into());
        let (state_tx, _) = watch::channel(AlertStateSummary::default());
        Self {
            inner: Mutex::new(EngineInner {
                config: AlertConfig {
                    usage,
                    temp,
                    alerts,
                },
                next_id: 1,
                rules: HashMap::new(),
                ring: VecDeque::with_capacity(CAPACITY),
                last_probe_mono_ms: None,
            }),
            started: Instant::now(),
            level: AtomicU8::new(AlertLevel::Ok as u8),
            state_tx,
            desktop_sink: Mutex::new(None),
            webhook_client: OnceLock::new(),
            webhook_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_WEBHOOKS)),
            hostname,
        }
    }

    fn client(&self) -> Option<reqwest::Client> {
        self.webhook_client
            .get_or_init(|| {
                let _ = rustls::crypto::ring::default_provider().install_default();
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()
            })
            .clone()
    }

    fn now_mono_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    /// Registers a desktop notification sink (the Windows tray thread).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_desktop_sink(&self, sink: DesktopSink) {
        *self
            .desktop_sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    /// Watches changes in the worst active alert severity and active count.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn state_watch(&self) -> watch::Receiver<AlertStateSummary> {
        self.state_tx.subscribe()
    }

    /// Lock-free current worst active alert level.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn level(&self) -> AlertLevel {
        AlertLevel::from_u8(self.level.load(Ordering::Acquire))
    }

    /// Current worst active alert level and active incident count for
    /// ``GET /metrics`` without locking the engine mutex.
    pub fn summary_counts(&self) -> (AlertLevel, usize) {
        let s = *self.state_tx.borrow();
        (s.level, s.active_count)
    }

    /// Whether background probe alert checks should run now: alerts must be
    /// enabled and no viewer or background task has checked probes within
    /// ``stale_after``.
    pub fn should_run_background_probes(&self, stale_after: Duration) -> bool {
        let now_mono = self.now_mono_ms();
        let stale_ms = stale_after.as_millis().min(u64::MAX as u128) as u64;
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !inner.config.alerts.enabled {
            return false;
        }
        inner
            .last_probe_mono_ms
            .is_none_or(|last| now_mono.saturating_sub(last) >= stale_ms)
    }

    /// Updates thresholds and alert settings live. Disabling alerts resolves
    /// currently active incidents immediately so the tray and dashboard clear.
    pub fn configure(&self, usage: UsageThresholds, temp: TempThresholds, alerts: AlertSettings) {
        let now_ms = now_unix_ms();
        let summary = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let disabling = inner.config.alerts.enabled && !alerts.enabled;
            inner.config = AlertConfig {
                usage,
                temp,
                alerts,
            };
            if disabling {
                inner.resolve_all(now_ms);
            }
            inner.summary()
        };
        self.publish_summary(summary);
    }

    /// Evaluates one sampler snapshot and dispatches any resulting alerts.
    pub fn evaluate_and_dispatch(&self, snapshot: &Snapshot) {
        let (notifications, settings) =
            self.evaluate_snapshot_at(snapshot, now_unix_ms(), self.now_mono_ms());
        self.dispatch(notifications, &settings);
    }

    /// Evaluates a completed service probe cycle and dispatches any outages or
    /// recoveries.
    pub fn evaluate_probes_and_dispatch(&self, probes: &[ProbeResult]) {
        let (notifications, settings) =
            self.evaluate_probes_at(probes, now_unix_ms(), self.now_mono_ms());
        self.dispatch(notifications, &settings);
    }

    /// Pure snapshot evaluation at explicit wall-clock and monotonic timestamps
    /// (used by tests and ``evaluate_and_dispatch``).
    pub fn evaluate_snapshot_at(
        &self,
        snapshot: &Snapshot,
        wall_ms: u64,
        mono_ms: u64,
    ) -> (Vec<AlertNotification>, AlertSettings) {
        let (notifications, settings, summary) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !inner.config.alerts.enabled {
                return (Vec::new(), inner.config.alerts.clone());
            }
            let usage = inner.config.usage;
            let temp = inner.config.temp;
            let mut notifications = Vec::new();
            let mut seen_keys = Vec::with_capacity(12);

            // CPU utilisation & temperature.
            seen_keys.push(RuleKey {
                metric: "cpu",
                target: String::new(),
            });
            inner.eval_numeric(
                RuleEval {
                    metric: "cpu",
                    target: "",
                    label: "CPU usage",
                    value: snapshot.cpu.usage,
                    warning: usage.cpu.warning,
                    critical: usage.cpu.critical,
                    hysteresis: UTIL_HYSTERESIS,
                    unit: "%",
                    wall_ms,
                    mono_ms,
                },
                || top_cpu_processes(snapshot),
                &mut notifications,
            );
            if snapshot.cpu.temp.is_finite() && snapshot.cpu.temp > 0.0 {
                let cpu_temp = snapshot.cpu.temp;
                seen_keys.push(RuleKey {
                    metric: "cpu_temp",
                    target: String::new(),
                });
                inner.eval_numeric(
                    RuleEval {
                        metric: "cpu_temp",
                        target: "",
                        label: "CPU temperature",
                        value: cpu_temp,
                        warning: temp.cpu.warning,
                        critical: temp.cpu.critical,
                        hysteresis: TEMP_HYSTERESIS,
                        unit: "°C",
                        wall_ms,
                        mono_ms,
                    },
                    || top_cpu_processes(snapshot),
                    &mut notifications,
                );
            }

            // GPU utilisation & temperature (single or multi-GPU).
            let gpu_list: Vec<&Gpu> = if !snapshot.gpus.is_empty() {
                snapshot.gpus.iter().collect()
            } else {
                snapshot.gpu.iter().collect()
            };
            let multi_gpu = gpu_list.len() > 1;
            for (idx, gpu) in gpu_list.iter().enumerate() {
                let target = if multi_gpu {
                    let duplicate = gpu_list
                        .iter()
                        .filter(|other| other.name == gpu.name)
                        .count()
                        > 1;
                    if duplicate {
                        format!("{} #{}", gpu.name, idx + 1)
                    } else {
                        gpu.name.clone()
                    }
                } else {
                    String::new()
                };
                seen_keys.push(RuleKey {
                    metric: "gpu",
                    target: target.clone(),
                });
                inner.eval_numeric(
                    RuleEval {
                        metric: "gpu",
                        target: &target,
                        label: "GPU usage",
                        value: gpu.usage,
                        warning: usage.gpu.warning,
                        critical: usage.gpu.critical,
                        hysteresis: UTIL_HYSTERESIS,
                        unit: "%",
                        wall_ms,
                        mono_ms,
                    },
                    || top_gpu_processes(snapshot),
                    &mut notifications,
                );
                if gpu.temp.is_finite() && gpu.temp > 0.0 {
                    let gpu_temp = gpu.temp;
                    seen_keys.push(RuleKey {
                        metric: "gpu_temp",
                        target: target.clone(),
                    });
                    inner.eval_numeric(
                        RuleEval {
                            metric: "gpu_temp",
                            target: &target,
                            label: "GPU temperature",
                            value: gpu_temp,
                            warning: temp.gpu.warning,
                            critical: temp.gpu.critical,
                            hysteresis: TEMP_HYSTERESIS,
                            unit: "°C",
                            wall_ms,
                            mono_ms,
                        },
                        || top_gpu_processes(snapshot),
                        &mut notifications,
                    );
                }
            }

            // Memory utilisation.
            seen_keys.push(RuleKey {
                metric: "memory",
                target: String::new(),
            });
            inner.eval_numeric(
                RuleEval {
                    metric: "memory",
                    target: "",
                    label: "Memory usage",
                    value: snapshot.mem.percent,
                    warning: usage.memory.warning,
                    critical: usage.memory.critical,
                    hysteresis: UTIL_HYSTERESIS,
                    unit: "%",
                    wall_ms,
                    mono_ms,
                },
                || top_mem_processes(snapshot),
                &mut notifications,
            );

            // Disk capacity & temperature per real writable volume (filtering
            // Linux loop/squashfs/iso9660/zero-size/duplicate-device mounts).
            if snapshot.disks.is_empty() {
                if snapshot.disk.total.is_finite() && snapshot.disk.total > 0.0 {
                    seen_keys.push(RuleKey {
                        metric: "disk",
                        target: "/".into(),
                    });
                    inner.eval_numeric(
                        RuleEval {
                            metric: "disk",
                            target: "/",
                            label: "Disk usage",
                            value: snapshot.disk.percent,
                            warning: usage.disk.warning,
                            critical: usage.disk.critical,
                            hysteresis: UTIL_HYSTERESIS,
                            unit: "%",
                            wall_ms,
                            mono_ms,
                        },
                        Vec::new,
                        &mut notifications,
                    );
                }
            } else {
                for disk in alertable_disks(&snapshot.disks) {
                    seen_keys.push(RuleKey {
                        metric: "disk",
                        target: disk.mountpoint.clone(),
                    });
                    inner.eval_numeric(
                        RuleEval {
                            metric: "disk",
                            target: &disk.mountpoint,
                            label: "Disk usage",
                            value: disk.percent,
                            warning: usage.disk.warning,
                            critical: usage.disk.critical,
                            hysteresis: UTIL_HYSTERESIS,
                            unit: "%",
                            wall_ms,
                            mono_ms,
                        },
                        Vec::new,
                        &mut notifications,
                    );
                    if let Some(disk_temp) = disk.temp.filter(|t| t.is_finite() && *t > 0.0) {
                        seen_keys.push(RuleKey {
                            metric: "disk_temp",
                            target: disk.mountpoint.clone(),
                        });
                        inner.eval_numeric(
                            RuleEval {
                                metric: "disk_temp",
                                target: &disk.mountpoint,
                                label: "Drive temperature",
                                value: disk_temp,
                                warning: temp.disk.warning,
                                critical: temp.disk.critical,
                                hysteresis: TEMP_HYSTERESIS,
                                unit: "°C",
                                wall_ms,
                                mono_ms,
                            },
                            Vec::new,
                            &mut notifications,
                        );
                    }
                }
            }

            // Resolve active snapshot-sourced rules whose sensor/volume
            // disappeared (e.g. sleeping dGPU or unmounted drive), emitting a
            // recovery notice when appropriate while preserving cooldown state.
            inner.handle_unseen(
                |k| !matches!(k.metric, "probe" | "probe_tls"),
                &seen_keys,
                wall_ms,
                mono_ms,
                &mut notifications,
            );

            let settings = inner.config.alerts.clone();
            let summary = inner.summary();
            (notifications, settings, summary)
        };
        self.publish_summary(summary);
        (notifications, settings)
    }

    /// Pure probe evaluation at explicit wall-clock and monotonic timestamps.
    pub fn evaluate_probes_at(
        &self,
        probes: &[ProbeResult],
        wall_ms: u64,
        mono_ms: u64,
    ) -> (Vec<AlertNotification>, AlertSettings) {
        let (notifications, settings, summary) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.last_probe_mono_ms = Some(mono_ms);
            if !inner.config.alerts.enabled {
                return (Vec::new(), inner.config.alerts.clone());
            }
            let cooldown_ms = inner.config.alerts.cooldown_seconds.saturating_mul(1000);
            let mut notifications = Vec::new();
            let mut seen_keys = Vec::with_capacity(probes.len());

            for probe in probes {
                // Key by (name, url) so duplicate probe labels never flap.
                let key = RuleKey {
                    metric: "probe",
                    target: format!("{}\0{}", probe.name, probe.url),
                };
                seen_keys.push(key.clone());

                if !probe.ok {
                    let detail = match (probe.status_code, probe.error.as_deref()) {
                        (Some(code), _) => format!("HTTP {code}"),
                        (None, Some(err)) if !err.is_empty() => truncate_detail(err, 96),
                        _ => "unreachable".into(),
                    };
                    let message = format!("Service {} is down ({detail})", probe.name);
                    let existing_id = inner.rules.get(&key).and_then(|r| r.active_incident_id);
                    if let Some(id) = existing_id {
                        if let Some(incident) = inner.find_incident_mut(id) {
                            incident.message = message;
                        }
                    } else {
                        let id = inner.next_id;
                        inner.next_id = inner.next_id.wrapping_add(1).max(1);
                        let incident = Incident {
                            id,
                            metric: "probe".into(),
                            target: probe.name.clone(),
                            severity: AlertSeverity::Critical,
                            active: true,
                            started_ms: wall_ms,
                            resolved_ms: None,
                            peak: probe.latency_ms as f64,
                            threshold: 0.0,
                            unit: String::new(),
                            message: message.clone(),
                            top_processes: Vec::new(),
                        };
                        let should_notify = {
                            let rule = inner.rules.entry(key).or_default();
                            let notify = rule
                                .last_notified_mono_ms
                                .is_none_or(|t| mono_ms.saturating_sub(t) >= cooldown_ms);
                            rule.active_incident_id = Some(id);
                            rule.active_severity = Some(AlertSeverity::Critical);
                            rule.notified_active = notify;
                            rule.last_subject = probe.name.clone();
                            rule.last_display_target = probe.name.clone();
                            if notify {
                                rule.last_notified_mono_ms = Some(mono_ms);
                            }
                            notify
                        };
                        if should_notify {
                            notifications.push(AlertNotification {
                                kind: NotificationKind::Critical,
                                title: format!("{} is down", probe.name),
                                body: message,
                                metric: "probe".into(),
                                target: probe.name.clone(),
                                value: probe.latency_ms as f64,
                                threshold: 0.0,
                                unit: String::new(),
                                top_processes: Vec::new(),
                                timestamp_ms: wall_ms,
                            });
                        }
                        inner.push_incident(incident);
                    }
                } else if let Some(rule) = inner.rules.get_mut(&key)
                    && let Some(id) = rule.active_incident_id.take()
                {
                    let was_notified = rule.notified_active;
                    rule.active_severity = None;
                    rule.notified_active = false;
                    if let Some(incident) = inner.find_incident_mut(id) {
                        incident.active = false;
                        incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                    }
                    if was_notified {
                        notifications.push(AlertNotification {
                            kind: NotificationKind::Resolved,
                            title: format!("{} recovered", probe.name),
                            body: format!(
                                "Service {} is back online ({} ms)",
                                probe.name, probe.latency_ms
                            ),
                            metric: "probe".into(),
                            target: probe.name.clone(),
                            value: probe.latency_ms as f64,
                            threshold: 0.0,
                            unit: "ms".into(),
                            top_processes: Vec::new(),
                            timestamp_ms: wall_ms,
                        });
                    }
                }

                // HTTPS TLS leaf certificate expiry alerting (<= 14 d warning,
                // <= 3 d critical; resolves once renewed past 14 days).
                let tls_key = RuleKey {
                    metric: "probe_tls",
                    target: format!("{}\0{}", probe.name, probe.url),
                };
                if let Some(days) = probe.tls_expiry_days {
                    seen_keys.push(tls_key.clone());
                    let tls_sev = if days <= 3 {
                        Some((AlertSeverity::Critical, 3.0))
                    } else if days <= 14 {
                        Some((AlertSeverity::Warning, 14.0))
                    } else {
                        None
                    };
                    if let Some((sev, threshold)) = tls_sev {
                        let when = if days < 0 {
                            format!("expired {} days ago", -days)
                        } else if days == 0 {
                            "expires today".into()
                        } else if days == 1 {
                            "expires in 1 day".into()
                        } else {
                            format!("expires in {days} days")
                        };
                        let message = format!("TLS certificate for {} {when}", probe.name);
                        let existing = inner
                            .rules
                            .get(&tls_key)
                            .and_then(|r| r.active_incident_id.zip(r.active_severity));
                        if let Some((id, prev_sev)) = existing {
                            if let Some(incident) = inner.find_incident_mut(id) {
                                incident.message = message.clone();
                                incident.peak = incident.peak.min(days as f64);
                                if sev == AlertSeverity::Critical {
                                    incident.severity = AlertSeverity::Critical;
                                    incident.threshold = threshold;
                                }
                            }
                            if sev == AlertSeverity::Critical && prev_sev == AlertSeverity::Warning
                            {
                                if let Some(rule) = inner.rules.get_mut(&tls_key) {
                                    rule.active_severity = Some(AlertSeverity::Critical);
                                    rule.notified_active = true;
                                    rule.last_notified_mono_ms = Some(mono_ms);
                                }
                                notifications.push(AlertNotification {
                                    kind: NotificationKind::Critical,
                                    title: format!("TLS certificate critical: {}", probe.name),
                                    body: message,
                                    metric: "probe_tls".into(),
                                    target: probe.name.clone(),
                                    value: days as f64,
                                    threshold,
                                    unit: "d".into(),
                                    top_processes: Vec::new(),
                                    timestamp_ms: wall_ms,
                                });
                            }
                        } else {
                            let id = inner.next_id;
                            inner.next_id = inner.next_id.wrapping_add(1).max(1);
                            let incident = Incident {
                                id,
                                metric: "probe_tls".into(),
                                target: probe.name.clone(),
                                severity: sev,
                                active: true,
                                started_ms: wall_ms,
                                resolved_ms: None,
                                peak: days as f64,
                                threshold,
                                unit: "d".into(),
                                message: message.clone(),
                                top_processes: Vec::new(),
                            };
                            let should_notify = {
                                let rule = inner.rules.entry(tls_key).or_default();
                                let notify = rule
                                    .last_notified_mono_ms
                                    .is_none_or(|t| mono_ms.saturating_sub(t) >= cooldown_ms);
                                rule.active_incident_id = Some(id);
                                rule.active_severity = Some(sev);
                                rule.notified_active = notify;
                                rule.last_subject = format!("TLS certificate for {}", probe.name);
                                rule.last_display_target = probe.name.clone();
                                if notify {
                                    rule.last_notified_mono_ms = Some(mono_ms);
                                }
                                notify
                            };
                            if should_notify {
                                notifications.push(AlertNotification {
                                    kind: match sev {
                                        AlertSeverity::Critical => NotificationKind::Critical,
                                        AlertSeverity::Warning => NotificationKind::Warning,
                                    },
                                    title: format!("TLS certificate expiring: {}", probe.name),
                                    body: message,
                                    metric: "probe_tls".into(),
                                    target: probe.name.clone(),
                                    value: days as f64,
                                    threshold,
                                    unit: "d".into(),
                                    top_processes: Vec::new(),
                                    timestamp_ms: wall_ms,
                                });
                            }
                            inner.push_incident(incident);
                        }
                    } else if let Some(rule) = inner.rules.get_mut(&tls_key)
                        && let Some(id) = rule.active_incident_id.take()
                    {
                        let was_notified = rule.notified_active;
                        rule.active_severity = None;
                        rule.notified_active = false;
                        if let Some(incident) = inner.find_incident_mut(id) {
                            incident.active = false;
                            incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                        }
                        if was_notified {
                            notifications.push(AlertNotification {
                                kind: NotificationKind::Resolved,
                                title: format!("TLS certificate renewed: {}", probe.name),
                                body: format!(
                                    "TLS certificate for {} is valid for {days} days",
                                    probe.name
                                ),
                                metric: "probe_tls".into(),
                                target: probe.name.clone(),
                                value: days as f64,
                                threshold: 14.0,
                                unit: "d".into(),
                                top_processes: Vec::new(),
                                timestamp_ms: wall_ms,
                            });
                        }
                    }
                } else if !probe.ok && inner.rules.contains_key(&tls_key) {
                    // Keep any existing TLS expiry alert open while the probe is
                    // still configured and failing (e.g. expired cert or transient
                    // outage), rather than falsely reporting "TLS certificate cleared".
                    seen_keys.push(tls_key);
                }
            }

            inner.handle_unseen(
                |k| matches!(k.metric, "probe" | "probe_tls"),
                &seen_keys,
                wall_ms,
                mono_ms,
                &mut notifications,
            );

            let settings = inner.config.alerts.clone();
            let summary = inner.summary();
            (notifications, settings, summary)
        };
        self.publish_summary(summary);
        (notifications, settings)
    }

    /// Returns the newest ``limit`` incidents (newest first) alongside the
    /// current active count, worst severity, and collector wall clock.
    pub fn response(&self, limit: usize) -> EventsResponse {
        let limit = limit.clamp(1, CAPACITY);
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let summary = inner.summary();
        let events = inner.ring.iter().rev().take(limit).cloned().collect();
        EventsResponse {
            now_ms: now_unix_ms(),
            active_count: summary.active_count,
            severity: summary.level.as_str(),
            events,
        }
    }

    /// Dispatches notifications to the desktop tray sink (if enabled) and
    /// spawns bounded async webhook POSTs (if configured).
    fn dispatch(&self, notifications: Vec<AlertNotification>, settings: &AlertSettings) {
        if notifications.is_empty() {
            return;
        }
        let desktop = if settings.desktop_notifications {
            self.desktop_sink
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        } else {
            None
        };
        let webhook_url = settings.webhook_url.trim();
        let has_webhook = !webhook_url.is_empty() && is_web_address(webhook_url);
        let format = resolve_webhook_format(webhook_url, &settings.webhook_format);

        for note in notifications {
            if let Some(sink) = &desktop {
                sink(&note);
            }
            if has_webhook
                && let Some(client) = self.client()
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let Ok(permit) = self.webhook_permits.clone().try_acquire_owned() else {
                    tracing::warn!(
                        "Skipping alert webhook delivery: too many webhook requests already in flight"
                    );
                    continue;
                };
                let url = webhook_url.to_string();
                let host = self.hostname.clone();
                handle.spawn(async move {
                    let _permit = permit;
                    if let Err(err) = dispatch_webhook(&client, &url, format, &host, &note).await {
                        tracing::warn!("Alert webhook delivery failed: {err}");
                    }
                });
            }
        }
    }

    /// Sends a synthetic test alert through the configured (or overridden)
    /// notification channels and returns a clear status sentence for Settings.
    pub async fn send_test(
        &self,
        request: Option<TestAlertRequest>,
    ) -> Result<String, AlertTestError> {
        let mut settings = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.config.alerts.clone()
        };
        if let Some(req) = request {
            if let Some(desktop) = req.desktop_notifications {
                settings.desktop_notifications = desktop;
            }
            if let Some(url) = req.webhook_url {
                settings.webhook_url = url.trim().to_string();
            }
            if let Some(fmt) = req.webhook_format {
                let lower = fmt.trim().to_ascii_lowercase();
                if !crate::config::WEBHOOK_FORMATS.contains(&lower.as_str()) {
                    return Err(AlertTestError::Invalid(
                        "The webhook format must be auto, generic, ntfy, discord or slack.".into(),
                    ));
                }
                settings.webhook_format = lower;
            }
        }
        let webhook_url = settings.webhook_url.trim();
        if !webhook_url.is_empty() && !is_web_address(webhook_url) {
            return Err(AlertTestError::Invalid(
                "The webhook address must start with http:// or https://.".into(),
            ));
        }

        let note = AlertNotification {
            kind: NotificationKind::Test,
            title: "Test alert".into(),
            body: format!("Vigil alert delivery on {} is working.", self.hostname),
            metric: "test".into(),
            target: String::new(),
            value: 0.0,
            threshold: 0.0,
            unit: String::new(),
            top_processes: Vec::new(),
            timestamp_ms: now_unix_ms(),
        };

        let mut sent_desktop = false;
        if settings.desktop_notifications {
            let sink = self
                .desktop_sink
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(sink) = sink {
                sink(&note);
                sent_desktop = true;
            }
        }

        let mut sent_webhook = false;
        if !webhook_url.is_empty() {
            let client = self.client().ok_or_else(|| {
                AlertTestError::Delivery("Couldn't build an HTTP client for webhooks.".into())
            })?;
            let format = resolve_webhook_format(webhook_url, &settings.webhook_format);
            dispatch_webhook(&client, webhook_url, format, &self.hostname, &note)
                .await
                .map_err(AlertTestError::Delivery)?;
            sent_webhook = true;
        }

        match (sent_desktop, sent_webhook) {
            (true, true) => Ok("Test alert sent to desktop and webhook.".into()),
            (true, false) => Ok("Test alert sent to desktop.".into()),
            (false, true) => Ok("Test alert sent to webhook.".into()),
            (false, false) => {
                if settings.desktop_notifications {
                    Err(AlertTestError::Invalid(
                        "No webhook is set, and desktop notifications need Windows tray mode."
                            .into(),
                    ))
                } else {
                    Err(AlertTestError::Invalid(
                        "Turn on desktop notifications or set a webhook address first.".into(),
                    ))
                }
            }
        }
    }

    fn publish_summary(&self, summary: AlertStateSummary) {
        self.level.store(summary.level as u8, Ordering::Release);
        self.state_tx.send_if_modified(|current| {
            let changed = *current != summary;
            *current = summary;
            changed
        });
    }
}

/// Filters mounted filesystems down to real writable volumes, skipping Linux
/// ``/dev/loop*`` snaps, read-only archive filesystems, zero-size volumes, and
/// duplicate bind/subvolume mounts of the same block device.
fn alertable_disks(disks: &[DiskInfo]) -> Vec<&DiskInfo> {
    let mut seen_devices: HashSet<&str> = HashSet::new();
    let mut out = Vec::with_capacity(disks.len());
    for disk in disks {
        if !disk.total.is_finite() || disk.total <= 0.0 {
            continue;
        }
        if disk.device.starts_with("/dev/loop") {
            continue;
        }
        if READONLY_IMAGE_FS
            .iter()
            .any(|fs| disk.fstype.eq_ignore_ascii_case(fs))
        {
            continue;
        }
        if !disk.device.is_empty() && !seen_devices.insert(disk.device.as_str()) {
            continue;
        }
        out.push(disk);
    }
    out
}

struct RuleEval<'a> {
    metric: &'static str,
    target: &'a str,
    label: &'a str,
    value: f64,
    warning: f64,
    critical: f64,
    hysteresis: f64,
    unit: &'static str,
    wall_ms: u64,
    mono_ms: u64,
}

impl EngineInner {
    fn summary(&self) -> AlertStateSummary {
        let mut active_count = 0usize;
        let mut level = AlertLevel::Ok;
        for incident in &self.ring {
            if incident.active {
                active_count += 1;
                match incident.severity {
                    AlertSeverity::Critical => level = AlertLevel::Critical,
                    AlertSeverity::Warning if level == AlertLevel::Ok => {
                        level = AlertLevel::Warning;
                    }
                    _ => {}
                }
            }
        }
        AlertStateSummary {
            level,
            active_count,
        }
    }

    fn resolve_all(&mut self, wall_ms: u64) {
        for incident in &mut self.ring {
            if incident.active {
                incident.active = false;
                incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
            }
        }
        self.rules.clear();
    }

    /// Resolves any active rule whose sensor, volume, or probe disappeared and
    /// emits a recovery notification if the incident had notified. Retains
    /// inactive rule entries until their cooldown elapses so a flapping sensor
    /// cannot bypass ``cooldown_seconds``.
    fn handle_unseen(
        &mut self,
        predicate: impl Fn(&RuleKey) -> bool,
        seen: &[RuleKey],
        wall_ms: u64,
        mono_ms: u64,
        notifications: &mut Vec<AlertNotification>,
    ) {
        let cooldown_ms = self.config.alerts.cooldown_seconds.saturating_mul(1000);
        let unseen: Vec<RuleKey> = self
            .rules
            .keys()
            .filter(|k| predicate(k) && !seen.contains(k))
            .cloned()
            .collect();

        for key in unseen {
            let resolved = if let Some(rule) = self.rules.get_mut(&key) {
                rule.breach_since_mono_ms = None;
                let id = rule.active_incident_id.take();
                let notified = rule.notified_active;
                let subject = rule.last_subject.clone();
                let display_target = rule.last_display_target.clone();
                rule.active_severity = None;
                rule.notified_active = false;
                id.map(|id| (id, notified, subject, display_target))
            } else {
                None
            };

            if let Some((id, was_notified, subject, display_target)) = resolved {
                let threshold = if let Some(incident) = self.find_incident_mut(id) {
                    incident.active = false;
                    incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                    incident.threshold
                } else {
                    0.0
                };
                if was_notified && !subject.is_empty() {
                    notifications.push(AlertNotification {
                        kind: NotificationKind::Resolved,
                        title: format!("{subject} cleared"),
                        body: format!("{subject} is no longer reporting an active breach"),
                        metric: key.metric.into(),
                        target: display_target,
                        value: 0.0,
                        threshold,
                        unit: String::new(),
                        top_processes: Vec::new(),
                        timestamp_ms: wall_ms,
                    });
                }
            }

            // Evict the map entry only once its cooldown has also expired.
            let should_remove = self.rules.get(&key).is_some_and(|rule| {
                rule.active_incident_id.is_none()
                    && rule
                        .last_notified_mono_ms
                        .is_none_or(|t| mono_ms.saturating_sub(t) >= cooldown_ms)
            });
            if should_remove {
                self.rules.remove(&key);
            }
        }
    }

    fn find_incident_mut(&mut self, id: u64) -> Option<&mut Incident> {
        self.ring.iter_mut().rev().find(|i| i.id == id)
    }

    fn push_incident(&mut self, incident: Incident) {
        if self.ring.len() == CAPACITY {
            // Prefer evicting the oldest resolved incident so long-running
            // active incidents stay visible.
            if let Some(pos) = self.ring.iter().position(|i| !i.active) {
                self.ring.remove(pos);
            } else {
                self.ring.pop_front();
            }
        }
        self.ring.push_back(incident);
    }

    fn eval_numeric(
        &mut self,
        eval: RuleEval<'_>,
        capture_processes: impl FnOnce() -> Vec<IncidentProcess>,
        notifications: &mut Vec<AlertNotification>,
    ) {
        if !eval.value.is_finite() {
            return;
        }
        let sustain_ms = self.config.alerts.sustain_seconds.saturating_mul(1000);
        let cooldown_ms = self.config.alerts.cooldown_seconds.saturating_mul(1000);
        // Clamp hysteresis so small user-configured warning thresholds still
        // have a reachable positive recovery value.
        let recovery_floor = eval.warning - eval.hysteresis.min(eval.warning * 0.5);
        let key = RuleKey {
            metric: eval.metric,
            target: eval.target.to_string(),
        };

        let band = if eval.value >= eval.critical {
            Some(AlertSeverity::Critical)
        } else if eval.value >= eval.warning {
            Some(AlertSeverity::Warning)
        } else {
            None
        };

        if let Some(severity) = band {
            let threshold = match severity {
                AlertSeverity::Critical => eval.critical,
                AlertSeverity::Warning => eval.warning,
            };
            let current_val = round1(eval.value);
            let subject = format_subject(eval.label, eval.target);

            let (action, incident_id) = {
                let rule = self.rules.entry(key.clone()).or_default();
                let since = *rule.breach_since_mono_ms.get_or_insert(eval.mono_ms);
                rule.last_subject = subject.clone();
                rule.last_display_target = eval.target.to_string();
                if let Some(id) = rule.active_incident_id {
                    let escalated = rule.active_severity == Some(AlertSeverity::Warning)
                        && severity == AlertSeverity::Critical;
                    if escalated {
                        rule.active_severity = Some(AlertSeverity::Critical);
                        rule.notified_active = true;
                        rule.last_notified_mono_ms = Some(eval.mono_ms);
                        (RuleAction::Escalate, Some(id))
                    } else {
                        (RuleAction::UpdatePeak, Some(id))
                    }
                } else if eval.mono_ms.saturating_sub(since) >= sustain_ms {
                    let id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    let notify = rule
                        .last_notified_mono_ms
                        .is_none_or(|t| eval.mono_ms.saturating_sub(t) >= cooldown_ms);
                    rule.active_incident_id = Some(id);
                    rule.active_severity = Some(severity);
                    rule.notified_active = notify;
                    if notify {
                        rule.last_notified_mono_ms = Some(eval.mono_ms);
                    }
                    (RuleAction::Open { notify }, Some(id))
                } else {
                    (RuleAction::Pending, None)
                }
            };

            match (action, incident_id) {
                (RuleAction::Open { notify }, Some(id)) => {
                    let procs = capture_processes();
                    let message =
                        incident_message(&subject, severity, threshold, current_val, eval.unit);
                    let incident = Incident {
                        id,
                        metric: eval.metric.into(),
                        target: eval.target.into(),
                        severity,
                        active: true,
                        started_ms: eval.wall_ms,
                        resolved_ms: None,
                        peak: current_val,
                        threshold,
                        unit: eval.unit.into(),
                        message: message.clone(),
                        top_processes: procs.clone(),
                    };
                    self.push_incident(incident);
                    if notify {
                        notifications.push(AlertNotification {
                            kind: severity_kind(severity),
                            title: format!("{subject} {}", severity.as_str()),
                            body: with_processes(&message, &procs),
                            metric: eval.metric.into(),
                            target: eval.target.into(),
                            value: current_val,
                            threshold,
                            unit: eval.unit.into(),
                            top_processes: procs,
                            timestamp_ms: eval.wall_ms,
                        });
                    }
                }
                (RuleAction::Escalate, Some(id)) => {
                    let (message, procs, peak) = if let Some(incident) = self.find_incident_mut(id)
                    {
                        incident.severity = AlertSeverity::Critical;
                        incident.threshold = threshold;
                        incident.peak = incident.peak.max(current_val);
                        let msg = incident_message(
                            &subject,
                            AlertSeverity::Critical,
                            threshold,
                            incident.peak,
                            eval.unit,
                        );
                        incident.message = msg.clone();
                        (msg, incident.top_processes.clone(), incident.peak)
                    } else {
                        let msg = incident_message(
                            &subject,
                            AlertSeverity::Critical,
                            threshold,
                            current_val,
                            eval.unit,
                        );
                        (msg, Vec::new(), current_val)
                    };
                    notifications.push(AlertNotification {
                        kind: NotificationKind::Critical,
                        title: format!("{subject} critical"),
                        body: with_processes(&message, &procs),
                        metric: eval.metric.into(),
                        target: eval.target.into(),
                        value: peak,
                        threshold,
                        unit: eval.unit.into(),
                        top_processes: procs,
                        timestamp_ms: eval.wall_ms,
                    });
                }
                (RuleAction::UpdatePeak, Some(id)) => {
                    if let Some(incident) = self.find_incident_mut(id)
                        && current_val > incident.peak
                    {
                        incident.peak = current_val;
                        incident.message = incident_message(
                            &subject,
                            incident.severity,
                            incident.threshold,
                            incident.peak,
                            eval.unit,
                        );
                    }
                }
                _ => {}
            }
        } else if eval.value < recovery_floor {
            // Strictly below the hysteresis band: reset pending breach and
            // resolve any active incident.
            let resolved = if let Some(rule) = self.rules.get_mut(&key) {
                rule.breach_since_mono_ms = None;
                let id = rule.active_incident_id.take();
                let notified = rule.notified_active;
                rule.active_severity = None;
                rule.notified_active = false;
                id.map(|id| (id, notified))
            } else {
                None
            };
            if let Some((id, was_notified)) = resolved {
                let threshold = if let Some(incident) = self.find_incident_mut(id) {
                    incident.active = false;
                    incident.resolved_ms = Some(eval.wall_ms.max(incident.started_ms));
                    incident.threshold
                } else {
                    eval.warning
                };
                if was_notified {
                    let subject = format_subject(eval.label, eval.target);
                    let current_val = round1(eval.value);
                    notifications.push(AlertNotification {
                        kind: NotificationKind::Resolved,
                        title: format!("{subject} recovered"),
                        body: format!(
                            "{subject} returned to normal ({}{})",
                            format_number(current_val),
                            eval.unit
                        ),
                        metric: eval.metric.into(),
                        target: eval.target.into(),
                        value: current_val,
                        threshold,
                        unit: eval.unit.into(),
                        top_processes: Vec::new(),
                        timestamp_ms: eval.wall_ms,
                    });
                }
            }
        } else {
            // Hysteresis deadband (recovery_floor <= value < warning):
            // an already-active incident stays active, while an un-opened
            // breach resets so sub-warning readings never trigger an alert.
            if let Some(rule) = self.rules.get_mut(&key)
                && rule.active_incident_id.is_none()
            {
                rule.breach_since_mono_ms = None;
            }
        }
    }
}

enum RuleAction {
    Pending,
    Open { notify: bool },
    Escalate,
    UpdatePeak,
}

fn severity_kind(severity: AlertSeverity) -> NotificationKind {
    match severity {
        AlertSeverity::Warning => NotificationKind::Warning,
        AlertSeverity::Critical => NotificationKind::Critical,
    }
}

fn format_subject(label: &str, target: &str) -> String {
    if target.is_empty() {
        label.to_string()
    } else {
        format!("{label} ({target})")
    }
}

fn incident_message(
    subject: &str,
    severity: AlertSeverity,
    threshold: f64,
    peak: f64,
    unit: &str,
) -> String {
    let verb = match severity {
        AlertSeverity::Critical => "reached critical above",
        AlertSeverity::Warning => "stayed above",
    };
    format!(
        "{subject} {verb} {}{} (peak {}{})",
        format_number(threshold),
        unit,
        format_number(peak),
        unit
    )
}

fn format_number(value: f64) -> String {
    if value.fract().abs() < 0.05 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

fn with_processes(message: &str, processes: &[IncidentProcess]) -> String {
    if processes.is_empty() {
        return message.to_string();
    }
    let summary: Vec<String> = processes
        .iter()
        .map(|p| format!("{} {}{}", p.name, format_number(p.value), p.unit))
        .collect();
    format!("{message} · Top: {}", summary.join(", "))
}

fn truncate_detail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

/// Sanitises an arbitrary string (hostname, probe name, mountpoint) into a
/// safe printable ASCII HTTP header value per RFC 9110.
fn sanitise_header_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(128));
    let mut prev_space = false;
    for ch in text.chars() {
        let mapped = match ch {
            '\u{2018}' | '\u{2019}' => Some('\''),
            '\u{201C}' | '\u{201D}' => Some('"'),
            '\u{2013}' | '\u{2014}' => Some('-'),
            '\u{00B0}' => None,
            c if c.is_ascii_graphic() => Some(c),
            c if c.is_whitespace() => Some(' '),
            _ => None,
        };
        if let Some(c) = mapped {
            if c == ' ' {
                if !out.is_empty() && !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(c);
                prev_space = false;
            }
            if out.len() >= 128 {
                break;
            }
        }
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        "Vigil alert".into()
    } else {
        trimmed.to_string()
    }
}

fn top_cpu_processes(snapshot: &Snapshot) -> Vec<IncidentProcess> {
    let cores = snapshot.cpu.cores.max(1) as f64;
    if !snapshot.processes_by_cpu.is_empty() {
        return snapshot
            .processes_by_cpu
            .iter()
            .filter_map(|p| {
                let raw = p.cpu / cores;
                let pct = raw.is_finite().then(|| round1(raw))?;
                (pct > 0.0).then(|| IncidentProcess {
                    pid: p.pid,
                    name: p.name.clone(),
                    value: pct,
                    unit: "%",
                })
            })
            .take(3)
            .collect();
    }
    let mut fallback: Vec<_> = snapshot
        .processes
        .iter()
        .filter_map(|p| {
            let raw = p.cpu / cores;
            let pct = raw.is_finite().then(|| round1(raw))?;
            (pct > 0.0).then(|| IncidentProcess {
                pid: p.pid,
                name: p.name.clone(),
                value: pct,
                unit: "%",
            })
        })
        .collect();
    fallback.sort_by(|a, b| b.value.total_cmp(&a.value));
    fallback.truncate(3);
    fallback
}

fn top_gpu_processes(snapshot: &Snapshot) -> Vec<IncidentProcess> {
    snapshot
        .processes_by_gpu
        .iter()
        .filter_map(|p| {
            let raw = p.gpu?;
            let pct = raw.is_finite().then(|| round1(raw))?;
            (pct > 0.0).then(|| IncidentProcess {
                pid: p.pid,
                name: p.name.clone(),
                value: pct,
                unit: "%",
            })
        })
        .take(3)
        .collect()
}

fn top_mem_processes(snapshot: &Snapshot) -> Vec<IncidentProcess> {
    snapshot
        .processes
        .iter()
        .filter_map(|p| {
            let mib = p.mem.is_finite().then(|| round1(p.mem))?;
            (mib > 0.0).then(|| IncidentProcess {
                pid: p.pid,
                name: p.name.clone(),
                value: mib,
                unit: " MiB",
            })
        })
        .take(3)
        .collect()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookFormat {
    Generic,
    Ntfy,
    Discord,
    Slack,
}

/// Resolves the wire payload format from the user's choice or the webhook URL.
pub fn resolve_webhook_format(url: &str, configured: &str) -> WebhookFormat {
    match configured.trim().to_ascii_lowercase().as_str() {
        "ntfy" => WebhookFormat::Ntfy,
        "discord" => WebhookFormat::Discord,
        "slack" => WebhookFormat::Slack,
        "generic" => WebhookFormat::Generic,
        _ => {
            let lower = url.to_ascii_lowercase();
            if lower.contains("discord.com/api/webhooks/")
                || lower.contains("discordapp.com/api/webhooks/")
            {
                WebhookFormat::Discord
            } else if lower.contains("hooks.slack.com/") {
                WebhookFormat::Slack
            } else if lower.contains("ntfy.sh/")
                || lower.contains("/ntfy")
                || lower.contains("://ntfy.")
            {
                WebhookFormat::Ntfy
            } else {
                WebhookFormat::Generic
            }
        }
    }
}

fn build_webhook_payload(
    format: WebhookFormat,
    host: &str,
    note: &AlertNotification,
) -> (Vec<u8>, &'static str, Vec<(&'static str, String)>) {
    match format {
        WebhookFormat::Ntfy => {
            let priority = match note.kind {
                NotificationKind::Critical => "urgent",
                NotificationKind::Warning => "high",
                NotificationKind::Resolved | NotificationKind::Test => "default",
            };
            let tags = match note.kind {
                NotificationKind::Critical => "rotating_light",
                NotificationKind::Warning => "warning",
                NotificationKind::Resolved => "white_check_mark",
                NotificationKind::Test => "bell",
            };
            let headers = vec![
                (
                    "Title",
                    sanitise_header_ascii(&format!("Vigil ({host}): {}", note.title)),
                ),
                ("Priority", priority.into()),
                ("Tags", tags.into()),
            ];
            (
                note.body.as_bytes().to_vec(),
                "text/plain; charset=utf-8",
                headers,
            )
        }
        WebhookFormat::Discord => {
            let color: u32 = match note.kind {
                NotificationKind::Critical => 0xf87171,
                NotificationKind::Warning => 0xeab54f,
                NotificationKind::Resolved => 0x34d399,
                NotificationKind::Test => 0x8b5cf6,
            };
            let payload = serde_json::json!({
                "embeds": [{
                    "title": format!("Vigil ({host}) — {}", note.title),
                    "description": note.body,
                    "color": color,
                }]
            });
            let body = serde_json::to_vec(&payload).unwrap_or_default();
            (body, "application/json", Vec::new())
        }
        WebhookFormat::Slack => {
            let payload = serde_json::json!({
                "text": format!("*Vigil ({host}) — {}*\n{}", note.title, note.body)
            });
            let body = serde_json::to_vec(&payload).unwrap_or_default();
            (body, "application/json", Vec::new())
        }
        WebhookFormat::Generic => {
            let payload = serde_json::json!({
                "event": note.kind.event_name(),
                "host": host,
                "severity": note.kind.severity_name(),
                "title": note.title,
                "message": note.body,
                "metric": note.metric,
                "target": note.target,
                "value": note.value,
                "threshold": note.threshold,
                "unit": note.unit,
                "top_processes": note.top_processes,
                "timestamp_ms": note.timestamp_ms,
            });
            let body = serde_json::to_vec(&payload).unwrap_or_default();
            (body, "application/json", Vec::new())
        }
    }
}

async fn dispatch_webhook(
    client: &reqwest::Client,
    url: &str,
    format: WebhookFormat,
    host: &str,
    note: &AlertNotification,
) -> Result<(), String> {
    let (body, content_type, extra_headers) = build_webhook_payload(format, host, note);
    let mut req = client
        .post(url)
        .timeout(WEBHOOK_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .body(body);
    for (name, value) in extra_headers {
        req = req.header(name, value);
    }
    let response = req
        .send()
        .await
        .map_err(|e| format!("Couldn't reach the webhook: {}.", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("The webhook answered HTTP {}.", response.status()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{Cpu, DiskInfo, Mem, Process, ProcessCpu};

    fn engine_with(sustain_seconds: u64, cooldown_seconds: u64) -> AlertEngine {
        AlertEngine::new(
            UsageThresholds::default(),
            TempThresholds::default(),
            AlertSettings {
                enabled: true,
                desktop_notifications: true,
                sustain_seconds,
                cooldown_seconds,
                webhook_url: String::new(),
                webhook_format: "auto".into(),
            },
        )
    }

    fn snap_cpu(usage: f64, temp: Option<f64>) -> Snapshot {
        Snapshot {
            cpu: Cpu {
                usage,
                temp: temp.unwrap_or(0.0),
                cores: 4,
                ..Cpu::default()
            },
            mem: Mem {
                total: 16.0,
                used: 4.0,
                free: 12.0,
                percent: 25.0,
                ..Mem::default()
            },
            processes_by_cpu: vec![
                ProcessCpu {
                    pid: 101,
                    username: "user".into(),
                    name: "cargo".into(),
                    mem: 400.0,
                    cpu: 240.0,
                    gpu: None,
                    count: None,
                },
                ProcessCpu {
                    pid: 102,
                    username: "user".into(),
                    name: "rustc".into(),
                    mem: 300.0,
                    cpu: 120.0,
                    gpu: None,
                    count: None,
                },
            ],
            ..Snapshot::default()
        }
    }

    #[test]
    fn brief_spike_below_sustain_window_does_not_open_incident() {
        let engine = engine_with(10, 300);
        for t in 0..=5 {
            let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(90.0, None), t * 1000, t * 1000);
            assert!(notes.is_empty());
        }
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(40.0, None), 6_000, 6_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 0);
        assert_eq!(engine.level(), AlertLevel::Ok);
    }

    #[test]
    fn sustained_breach_opens_escalates_and_recovers_with_hysteresis() {
        let engine = engine_with(5, 300);
        for t in 0..5 {
            let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(85.0, None), t * 1000, t * 1000);
            assert!(notes.is_empty(), "should not fire at {t}s");
        }
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(88.4, None), 5_000, 5_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Warning);
        assert_eq!(notes[0].top_processes.len(), 2);
        assert_eq!(notes[0].top_processes[0].name, "cargo");
        assert_eq!(notes[0].top_processes[0].value, 60.0);
        assert_eq!(engine.level(), AlertLevel::Warning);

        // Inside 5% hysteresis deadband (75..80%): stays active.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(77.0, None), 6_000, 6_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 1);

        // Jumps to 97.2%: escalates Warning -> Critical and preserves critical wording on higher peak.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(97.2, None), 7_000, 7_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Critical);
        assert_eq!(engine.level(), AlertLevel::Critical);
        engine.evaluate_snapshot_at(&snap_cpu(99.1, None), 7_500, 7_500);
        let escalated = &engine.response(10).events[0];
        assert_eq!(escalated.peak, 99.1);
        assert!(escalated.message.contains("reached critical above"));

        // Drops below 75% recovery floor -> resolves & notifies.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(70.0, None), 8_000, 8_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Resolved);
        let resp = engine.response(10);
        assert_eq!(resp.active_count, 0);
        assert_eq!(resp.severity, "ok");
        assert!(!resp.events[0].active);
        assert_eq!(resp.events[0].resolved_ms, Some(8_000));
    }

    #[test]
    fn backward_wall_clock_step_does_not_starve_sustain_or_cooldown() {
        let engine = engine_with(5, 60);
        // Wall clock steps backward by 10 minutes mid-breach while monotonic time advances.
        engine.evaluate_snapshot_at(&snap_cpu(88.0, None), 1_000_000, 1_000);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(88.0, None), 400_000, 6_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Warning);
    }

    #[test]
    fn cooldown_suppresses_repeat_notifications_even_across_transient_sensor_drop() {
        let engine = engine_with(1, 60);
        // CPU temp breaches at 82 C and opens + notifies.
        engine.evaluate_snapshot_at(&snap_cpu(20.0, Some(82.0)), 0, 0);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(20.0, Some(82.0)), 1_000, 1_000);
        assert_eq!(notes.len(), 1);

        // Sensor transiently drops to 0.0 (unavailable): resolves and notifies once,
        // without wiping cooldown.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(20.0, None), 2_000, 2_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Resolved);

        // Sensor returns hot 8 seconds later (still inside 60s cooldown):
        // incident opens in /events, notification is suppressed.
        engine.evaluate_snapshot_at(&snap_cpu(20.0, Some(84.0)), 10_000, 10_000);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(20.0, Some(84.0)), 11_000, 11_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 1);
    }

    #[test]
    fn loop_readonly_zero_and_duplicate_device_mounts_do_not_alert() {
        let engine = engine_with(1, 0);
        let mut snap = snap_cpu(10.0, None);
        snap.disks = vec![
            DiskInfo {
                device: "/dev/loop0".into(),
                mountpoint: "/snap/core22/1".into(),
                label: String::new(),
                fstype: "squashfs".into(),
                total: 0.07,
                used: 0.07,
                free: 0.0,
                percent: 100.0,
                io: None,
                temp: None,
            },
            DiskInfo {
                device: "/dev/sr0".into(),
                mountpoint: "/media/iso".into(),
                label: String::new(),
                fstype: "iso9660".into(),
                total: 4.5,
                used: 4.5,
                free: 0.0,
                percent: 100.0,
                io: None,
                temp: None,
            },
            DiskInfo {
                device: "/dev/sdc1".into(),
                mountpoint: "/mnt/empty".into(),
                label: String::new(),
                fstype: "ext4".into(),
                total: 0.0,
                used: 0.0,
                free: 0.0,
                percent: 100.0,
                io: None,
                temp: None,
            },
            DiskInfo {
                device: "/dev/nvme0n1p2".into(),
                mountpoint: "/".into(),
                label: String::new(),
                fstype: "btrfs".into(),
                total: 500.0,
                used: 480.0,
                free: 20.0,
                percent: 96.0,
                io: None,
                temp: None,
            },
            DiskInfo {
                device: "/dev/nvme0n1p2".into(),
                mountpoint: "/home".into(),
                label: String::new(),
                fstype: "btrfs".into(),
                total: 500.0,
                used: 480.0,
                free: 20.0,
                percent: 96.0,
                io: None,
                temp: None,
            },
        ];
        engine.evaluate_snapshot_at(&snap, 0, 0);
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 1_000, 1_000);
        // Only the single primary mount ("/") for /dev/nvme0n1p2 should fire.
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].target, "/");
        assert_eq!(engine.response(10).active_count, 1);
    }

    #[test]
    fn probes_open_recover_and_disambiguate_duplicate_names() {
        let engine = engine_with(10, 300);
        let mixed = vec![
            ProbeResult {
                name: "API".into(),
                url: "https://a.example".into(),
                ok: false,
                status_code: Some(503),
                latency_ms: 420,
                error: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
            ProbeResult {
                name: "API".into(),
                url: "https://b.example".into(),
                ok: true,
                status_code: Some(200),
                latency_ms: 20,
                error: None,
                tls_expiry_days: Some(9),
                uptime_percent: None,
                history_ms: Vec::new(),
            },
        ];
        let (notes, _) = engine.evaluate_probes_at(&mixed, 1_000, 1_000);
        // Down probe (Critical) + expiring TLS cert <= 14 d (Warning).
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].kind, NotificationKind::Critical);
        assert_eq!(notes[1].kind, NotificationKind::Warning);
        assert_eq!(engine.level(), AlertLevel::Critical);

        // Snapshot tick must NOT prune the active probe or TLS rules.
        engine.evaluate_snapshot_at(&snap_cpu(10.0, None), 2_000, 2_000);
        assert_eq!(engine.response(10).active_count, 2);

        // Same mixed probe cycle again must NOT flap or re-notify.
        let (notes, _) = engine.evaluate_probes_at(&mixed, 32_000, 32_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 2);

        // First probe recovers, second probe renews TLS certificate to 60 days.
        let up = vec![
            ProbeResult {
                name: "API".into(),
                url: "https://a.example".into(),
                ok: true,
                status_code: Some(200),
                latency_ms: 35,
                error: None,
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
            ProbeResult {
                tls_expiry_days: Some(60),
                ..mixed[1].clone()
            },
        ];
        let (notes, _) = engine.evaluate_probes_at(&up, 62_000, 62_000);
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|n| n.kind == NotificationKind::Resolved));
        assert_eq!(engine.response(10).active_count, 0);
    }

    #[test]
    fn unmounted_disk_and_disabling_alerts_resolve_active_incidents() {
        let engine = engine_with(1, 0);
        let mut snap = snap_cpu(10.0, None);
        snap.disks = vec![DiskInfo {
            device: "/dev/sdb1".into(),
            mountpoint: "/mnt/usb".into(),
            label: String::new(),
            fstype: "ext4".into(),
            total: 100.0,
            used: 96.0,
            free: 4.0,
            percent: 96.0,
            io: None,
            temp: Some(68.0),
        }];
        engine.evaluate_snapshot_at(&snap, 0, 0);
        engine.evaluate_snapshot_at(&snap, 1_000, 1_000);
        assert_eq!(engine.response(10).active_count, 2);

        // Unmount USB drive -> both incidents resolve and emit recovery notices.
        snap.disks.clear();
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 2_000, 2_000);
        assert_eq!(notes.len(), 2);
        assert_eq!(engine.response(10).active_count, 0);

        // Re-open a CPU incident, then disable alerts via configure().
        engine.evaluate_snapshot_at(&snap_cpu(98.0, None), 3_000, 3_000);
        engine.evaluate_snapshot_at(&snap_cpu(98.0, None), 4_000, 4_000);
        assert_eq!(engine.response(10).active_count, 1);
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            AlertSettings {
                enabled: false,
                ..AlertSettings::default()
            },
        );
        assert_eq!(engine.response(10).active_count, 0);
        assert_eq!(engine.level(), AlertLevel::Ok);
    }

    #[test]
    fn webhook_format_detection_header_sanitisation_and_payloads() {
        assert_eq!(
            resolve_webhook_format("https://ntfy.sh/vigil-home", "auto"),
            WebhookFormat::Ntfy
        );
        assert_eq!(
            resolve_webhook_format("https://discord.com/api/webhooks/123/abc", "auto"),
            WebhookFormat::Discord
        );
        assert_eq!(
            resolve_webhook_format("https://hooks.slack.com/services/T/B/X", "auto"),
            WebhookFormat::Slack
        );
        assert_eq!(
            resolve_webhook_format("https://hooks.example.com/vigil", "auto"),
            WebhookFormat::Generic
        );
        assert_eq!(
            resolve_webhook_format("https://custom.lan/push", "ntfy"),
            WebhookFormat::Ntfy
        );

        let note = AlertNotification {
            kind: NotificationKind::Warning,
            title: "CPU usage\r\nwarning".into(),
            body: "CPU usage stayed above 80% (peak 85%)".into(),
            metric: "cpu".into(),
            target: String::new(),
            value: 85.0,
            threshold: 80.0,
            unit: "%".into(),
            top_processes: Vec::new(),
            timestamp_ms: 12345,
        };
        let (body, ctype, headers) =
            build_webhook_payload(WebhookFormat::Ntfy, "Chris\u{2019}s PC", &note);
        assert_eq!(ctype, "text/plain; charset=utf-8");
        assert!(headers.iter().any(|(k, v)| *k == "Priority" && v == "high"));
        let title = headers
            .iter()
            .find(|(k, _)| *k == "Title")
            .unwrap()
            .1
            .as_str();
        assert_eq!(title, "Vigil (Chris's PC): CPU usage warning");
        assert!(title.is_ascii() && !title.contains('\r') && !title.contains('\n'));
        assert!(String::from_utf8(body).unwrap().contains("peak 85%"));

        let (body, ctype, _) = build_webhook_payload(WebhookFormat::Discord, "rig", &note);
        assert_eq!(ctype, "application/json");
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["embeds"][0]["color"], 0xeab54f);

        let (body, _, _) = build_webhook_payload(WebhookFormat::Slack, "rig", &note);
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(parsed["text"].as_str().unwrap().contains("Vigil (rig)"));

        let (body, _, _) = build_webhook_payload(WebhookFormat::Generic, "rig", &note);
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["event"], "alert");
        assert_eq!(parsed["host"], "rig");
        assert_eq!(parsed["severity"], "warning");
    }

    #[test]
    fn memory_breach_captures_top_processes_and_ring_evicts_resolved_before_active() {
        let engine = engine_with(1, 0);
        let mut snap = snap_cpu(10.0, None);
        snap.mem.percent = 92.0;
        snap.processes = vec![
            Process {
                pid: 400,
                username: "user".into(),
                name: "firefox".into(),
                mem: 2048.5,
                cpu: 5.0,
                gpu: None,
                count: None,
            },
            Process {
                pid: 401,
                username: "user".into(),
                name: "rust-analyzer".into(),
                mem: f64::INFINITY,
                cpu: 2.0,
                gpu: None,
                count: None,
            },
        ];
        engine.evaluate_snapshot_at(&snap, 0, 0);
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 1_000, 1_000);
        assert_eq!(notes.len(), 1);
        // Non-finite INFINITY entry is safely skipped rather than serialising as null.
        assert_eq!(notes[0].top_processes.len(), 1);
        assert_eq!(notes[0].top_processes[0].name, "firefox");
        assert_eq!(notes[0].top_processes[0].value, 2048.5);
        assert_eq!(notes[0].top_processes[0].unit, " MiB");

        for i in 0..(CAPACITY as u64 + 5) {
            let t = 2_000 + i * 2_000;
            engine.evaluate_probes_at(
                &[ProbeResult {
                    name: "Flap".into(),
                    url: "https://flap.example".into(),
                    ok: false,
                    status_code: Some(500),
                    latency_ms: 10,
                    error: None,
                    tls_expiry_days: None,
                    uptime_percent: None,
                    history_ms: Vec::new(),
                }],
                t,
                t,
            );
            engine.evaluate_probes_at(
                &[ProbeResult {
                    name: "Flap".into(),
                    url: "https://flap.example".into(),
                    ok: true,
                    status_code: Some(200),
                    latency_ms: 10,
                    error: None,
                    tls_expiry_days: None,
                    uptime_percent: None,
                    history_ms: Vec::new(),
                }],
                t + 1_000,
                t + 1_000,
            );
        }
        let resp = engine.response(CAPACITY);
        assert_eq!(resp.events.len(), CAPACITY);
        assert_eq!(resp.active_count, 1);
        assert!(resp.events.iter().any(|e| e.active && e.metric == "memory"));
    }

    #[test]
    fn expired_or_failing_https_probe_does_not_falsely_resolve_active_tls_alert() {
        let engine = engine_with(1, 0);
        // Open a Critical TLS expiry alert when cert is at 2 days.
        let (notes, _) = engine.evaluate_probes_at(
            &[ProbeResult {
                name: "Portal".into(),
                url: "https://portal.example".into(),
                ok: true,
                status_code: Some(200),
                latency_ms: 25,
                error: None,
                tls_expiry_days: Some(2),
                uptime_percent: Some(100.0),
                history_ms: vec![Some(25)],
            }],
            1_000,
            1_000,
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "probe_tls");

        // Probe later fails with no TLS reading (e.g. expired cert or timeout):
        // the active probe_tls incident must stay open rather than falsely clearing.
        let (notes, _) = engine.evaluate_probes_at(
            &[ProbeResult {
                name: "Portal".into(),
                url: "https://portal.example".into(),
                ok: false,
                status_code: None,
                latency_ms: 100,
                error: Some("certificate expired".into()),
                tls_expiry_days: None,
                uptime_percent: Some(50.0),
                history_ms: vec![Some(25), None],
            }],
            2_000,
            2_000,
        );
        assert!(
            !notes
                .iter()
                .any(|n| n.metric == "probe_tls" && n.kind == NotificationKind::Resolved),
            "failing HTTPS probe must not emit false TLS resolution: {notes:?}"
        );
        assert!(
            engine
                .response(10)
                .events
                .iter()
                .any(|e| e.active && e.metric == "probe_tls")
        );
    }
}
