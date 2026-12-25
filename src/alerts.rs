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

use crate::config::{
    ALERT_RULE_KEYS, AlertSettings, MAX_WEBHOOK_AUTH_LEN, TempThresholds, UsageThresholds,
    is_web_address, is_webhook_auth_valid,
};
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
/// Maximum alert snooze duration (24 hours).
pub const MAX_SNOOZE_MINUTES: u32 = 1_440;
/// Grace period after system resume from sleep/hibernate during which pending
/// breach timers stay reset so wake spikes never trigger false sustained alerts.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const WAKE_GRACE_MS: u64 = 15_000;
/// Sustained slow service probe thresholds (matching dashboard slow threshold).
const SLOW_PROBE_MS: u64 = 800;
const SLOW_PROBE_RECOVER_MS: u64 = 700;
const SLOW_PROBE_CONSECUTIVE: u32 = 2;
/// Fast-fill disk warning constants (rolling ~3 min lookback, 30 s sample stride).
const DISK_GROWTH_SAMPLE_MS: u64 = 30_000;
const DISK_GROWTH_MIN_SPAN_MS: u64 = 60_000;
const DISK_GROWTH_MAX_SAMPLES: usize = 6;
const DISK_GROWTH_MIN_DROP_GIB: f64 = 0.5;
const DISK_GROWTH_WARN_MINS: f64 = 60.0;
const DISK_GROWTH_RECOVER_MINS: f64 = 90.0;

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
    /// Wall-clock Unix ms until outbound alert notifications are muted, when
    /// snooze is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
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
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TestAlertRequest {
    pub desktop_notifications: Option<bool>,
    pub webhook_url: Option<String>,
    pub webhook_format: Option<String>,
    pub webhook_authorization: Option<String>,
}

impl std::fmt::Debug for TestAlertRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redact = |opt: &Option<String>| {
            opt.as_deref()
                .map(|s| if s.is_empty() { "" } else { "<redacted>" })
        };
        f.debug_struct("TestAlertRequest")
            .field("desktop_notifications", &self.desktop_notifications)
            .field("webhook_url", &redact(&self.webhook_url))
            .field("webhook_format", &self.webhook_format)
            .field(
                "webhook_authorization",
                &redact(&self.webhook_authorization),
            )
            .finish()
    }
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
    /// Active maintenance mute expiry (monotonic and wall-clock ms).
    snoozed_until_mono_ms: Option<u64>,
    snoozed_until_wall_ms: Option<u64>,
    /// Post-sleep wake grace window (monotonic ms).
    wake_grace_until_mono_ms: Option<u64>,
    /// Previous per-interface ``(mono_ms, drops + errors)`` for rate-of-change
    /// network error alerts (boot-time counters never alert).
    net_err_prev: HashMap<String, (u64, u64)>,
    /// Consecutive slow-sweep counters keyed by ``name\0url``.
    slow_probe_streaks: HashMap<String, u32>,
    /// Rolling free-GiB baselines keyed by mountpoint for fast-fill alerts.
    disk_free_baseline: HashMap<String, VecDeque<(u64, f64)>>,
    /// Monotonic counter bumped whenever incidents or snooze state change.
    revision: u64,
}

/// Thread-safe sustained-breach alert engine and bounded incident store.
pub struct AlertEngine {
    inner: Mutex<EngineInner>,
    started: Instant,
    level: AtomicU8,
    state_tx: watch::Sender<AlertStateSummary>,
    revision_tx: watch::Sender<u64>,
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
        let (revision_tx, _) = watch::channel(0u64);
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
                snoozed_until_mono_ms: None,
                snoozed_until_wall_ms: None,
                wake_grace_until_mono_ms: None,
                net_err_prev: HashMap::new(),
                slow_probe_streaks: HashMap::new(),
                disk_free_baseline: HashMap::new(),
                revision: 0,
            }),
            started: Instant::now(),
            level: AtomicU8::new(AlertLevel::Ok as u8),
            state_tx,
            revision_tx,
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

    /// Watches a monotonic revision bumped whenever incidents open, escalate,
    /// resolve, or alert snooze state changes (used by the compact window).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn subscribe_revision(&self) -> watch::Receiver<u64> {
        self.revision_tx.subscribe()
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

    /// Mutes outbound desktop and webhook notifications for ``duration``
    /// (capped at 24 hours; ``Duration::ZERO`` clears the mute). Incidents
    /// continue recording and resolving normally in ``GET /events``.
    pub fn snooze(&self, duration: Duration) -> Option<u64> {
        self.snooze_at(duration, now_unix_ms(), self.now_mono_ms())
    }

    pub(crate) fn snooze_at(&self, duration: Duration, wall_ms: u64, mono_ms: u64) -> Option<u64> {
        let (until, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if duration.is_zero() {
                let was_snoozed =
                    inner.snoozed_until_mono_ms.is_some() || inner.snoozed_until_wall_ms.is_some();
                inner.snoozed_until_mono_ms = None;
                inner.snoozed_until_wall_ms = None;
                if was_snoozed {
                    inner.mark_changed();
                }
                (None, inner.revision)
            } else {
                let max_ms = u64::from(MAX_SNOOZE_MINUTES).saturating_mul(60_000);
                let dur_ms = (duration.as_millis().min(u64::MAX as u128) as u64).min(max_ms);
                let until_mono = mono_ms.saturating_add(dur_ms);
                let until_wall = wall_ms.saturating_add(dur_ms);
                inner.snoozed_until_mono_ms = Some(until_mono);
                inner.snoozed_until_wall_ms = Some(until_wall);
                inner.mark_changed();
                (Some(until_wall), inner.revision)
            }
        };
        self.publish_revision(revision);
        until
    }

    /// Wall-clock Unix ms when the active snooze expires, or ``None`` if not
    /// muted (auto-clearing an expired snooze).
    pub fn snoozed_until_ms(&self) -> Option<u64> {
        let now_mono = self.now_mono_ms();
        let (until, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let until = inner.active_snooze_wall_ms(now_mono);
            (until, inner.revision)
        };
        self.publish_revision(revision);
        until
    }

    /// Whether outbound notifications are currently muted by snooze.
    pub fn is_snoozed(&self) -> bool {
        self.snoozed_until_ms().is_some()
    }

    /// Called when the host wakes from sleep/hibernate: clears pending
    /// non-active breach timers and rate baselines for a short grace window so
    /// wake-up spikes never trigger false sustained alerts.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn note_system_resume(&self) {
        self.note_system_resume_at(self.now_mono_ms());
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub(crate) fn note_system_resume_at(&self, mono_ms: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.wake_grace_until_mono_ms = Some(mono_ms.saturating_add(WAKE_GRACE_MS));
        for rule in inner.rules.values_mut() {
            if rule.active_incident_id.is_none() {
                rule.breach_since_mono_ms = None;
            }
        }
        inner.net_err_prev.clear();
        inner.disk_free_baseline.clear();
    }

    /// Whether background probe alert checks should run now: alerts must be
    /// enabled, at least one probe alert rule must be enabled, and no viewer
    /// or background task has checked probes within ``stale_after``.
    pub fn should_run_background_probes(&self, stale_after: Duration) -> bool {
        let now_mono = self.now_mono_ms();
        let stale_ms = stale_after.as_millis().min(u64::MAX as u128) as u64;
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !inner.config.alerts.enabled || !inner.config.alerts.rules.any_probe_enabled() {
            return false;
        }
        inner
            .last_probe_mono_ms
            .is_none_or(|last| now_mono.saturating_sub(last) >= stale_ms)
    }

    /// Updates thresholds and alert settings live. Disabling alerts globally or
    /// turning off individual rules resolves currently active incidents and
    /// clears pending timers/baselines for those rules immediately so the tray
    /// and dashboard stay in sync.
    pub fn configure(&self, usage: UsageThresholds, temp: TempThresholds, alerts: AlertSettings) {
        let now_ms = now_unix_ms();
        let (summary, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let disabling = inner.config.alerts.enabled && !alerts.enabled;
            let new_rules = alerts.rules;
            let enabled_now = alerts.enabled;
            inner.config = AlertConfig {
                usage,
                temp,
                alerts,
            };
            if disabling {
                inner.resolve_all(now_ms);
            } else if enabled_now {
                for metric in ALERT_RULE_KEYS {
                    if !new_rules.is_enabled(metric) {
                        inner.resolve_metric(metric, now_ms);
                    }
                }
            }
            (inner.summary(), inner.revision)
        };
        self.publish_summary(summary, revision);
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
        let (notifications, settings, summary, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !inner.config.alerts.enabled {
                return (Vec::new(), inner.config.alerts.clone());
            }
            if inner
                .wake_grace_until_mono_ms
                .is_some_and(|until| mono_ms < until)
            {
                // During the post-sleep wake grace window, skip snapshot
                // evaluations so brief resume bursts never open false alerts.
                let settings = inner.config.alerts.clone();
                return (Vec::new(), settings);
            }
            inner.wake_grace_until_mono_ms = None;
            let usage = inner.config.usage;
            let temp = inner.config.temp;
            let enabled_rules = inner.config.alerts.rules;
            let mut notifications = Vec::new();
            let mut seen_keys = Vec::with_capacity(16);

            // CPU utilisation & temperature.
            if enabled_rules.cpu {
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
            }
            if enabled_rules.cpu_temp && snapshot.cpu.temp.is_finite() && snapshot.cpu.temp > 0.0 {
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
            if enabled_rules.gpu || enabled_rules.gpu_temp {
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
                    if enabled_rules.gpu {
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
                    }
                    if enabled_rules.gpu_temp && gpu.temp.is_finite() && gpu.temp > 0.0 {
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
            }

            // Memory utilisation.
            if enabled_rules.memory {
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
            }

            // Swap thrashing (zero extra syscalls: already in ``Snapshot::mem``).
            if enabled_rules.swap
                && snapshot.mem.swap_total.is_finite()
                && snapshot.mem.swap_total > 0.0
            {
                seen_keys.push(RuleKey {
                    metric: "swap",
                    target: String::new(),
                });
                inner.eval_numeric(
                    RuleEval {
                        metric: "swap",
                        target: "",
                        label: "Swap usage",
                        value: snapshot.mem.swap_percent,
                        warning: 80.0,
                        critical: 95.0,
                        hysteresis: UTIL_HYSTERESIS,
                        unit: "%",
                        wall_ms,
                        mono_ms,
                    },
                    || top_mem_processes(snapshot),
                    &mut notifications,
                );
            }

            // Low battery while discharging on battery power (<= 20% warning,
            // <= 10% critical; recovers on AC or >= 25%).
            if enabled_rules.battery
                && let Some(bat) = &snapshot.battery
                && bat.percent.is_finite()
            {
                seen_keys.push(RuleKey {
                    metric: "battery",
                    target: String::new(),
                });
                inner.eval_low_battery(bat, wall_ms, mono_ms, &mut notifications);
            }

            // Linux PSI stall pressure (CPU some, Memory full, I/O full).
            if enabled_rules.pressure
                && let Some(psi) = &snapshot.pressure
            {
                let psi_rules: [(&str, &str, f64, bool); 3] = [
                    ("CPU", "CPU stall pressure", psi.cpu_some_avg10, true),
                    ("Memory", "Memory stall pressure", psi.mem_full_avg10, false),
                    ("I/O", "I/O stall pressure", psi.io_full_avg10, false),
                ];
                for (target, label, val, use_cpu_procs) in psi_rules {
                    seen_keys.push(RuleKey {
                        metric: "pressure",
                        target: target.into(),
                    });
                    let capture = || {
                        if use_cpu_procs {
                            top_cpu_processes(snapshot)
                        } else if target == "Memory" {
                            top_mem_processes(snapshot)
                        } else {
                            Vec::new()
                        }
                    };
                    inner.eval_numeric(
                        RuleEval {
                            metric: "pressure",
                            target,
                            label,
                            value: val,
                            warning: 25.0,
                            critical: 50.0,
                            hysteresis: UTIL_HYSTERESIS,
                            unit: "%",
                            wall_ms,
                            mono_ms,
                        },
                        capture,
                        &mut notifications,
                    );
                }
            }

            // Network drop / error bursts (delta rate per second so historical
            // counters since boot never trigger false alerts).
            if enabled_rules.net_errors {
                let mut seen_ifaces: HashSet<&str> = HashSet::new();
                for iface in &snapshot.network_interfaces {
                    seen_ifaces.insert(iface.name.as_str());
                    let total = iface
                        .dropin
                        .saturating_add(iface.dropout)
                        .saturating_add(iface.error_in)
                        .saturating_add(iface.error_out);
                    let prev = inner
                        .net_err_prev
                        .insert(iface.name.clone(), (mono_ms, total));
                    if let Some((prev_mono, prev_total)) = prev
                        && mono_ms > prev_mono
                        && total >= prev_total
                    {
                        let elapsed_s = (mono_ms - prev_mono) as f64 / 1000.0;
                        let rate = (total - prev_total) as f64 / elapsed_s;
                        seen_keys.push(RuleKey {
                            metric: "net_errors",
                            target: iface.name.clone(),
                        });
                        inner.eval_numeric(
                            RuleEval {
                                metric: "net_errors",
                                target: &iface.name,
                                label: "Network drops/errors",
                                value: rate,
                                warning: 5.0,
                                critical: 25.0,
                                hysteresis: 2.0,
                                unit: "/s",
                                wall_ms,
                                mono_ms,
                            },
                            Vec::new,
                            &mut notifications,
                        );
                    }
                }
                inner
                    .net_err_prev
                    .retain(|name, _| seen_ifaces.contains(name.as_str()));
            } else {
                inner.net_err_prev.clear();
            }

            // Disk capacity, temperature & fast-fill projection per real
            // writable volume (filtering Linux loop/squashfs/iso9660/zero-size/
            // duplicate-device mounts).
            if snapshot.disks.is_empty() {
                inner.disk_free_baseline.clear();
                if enabled_rules.disk
                    && snapshot.disk.total.is_finite()
                    && snapshot.disk.total > 0.0
                {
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
                let alertable = alertable_disks(&snapshot.disks);
                if enabled_rules.disk_growth {
                    let seen_mounts: HashSet<&str> =
                        alertable.iter().map(|d| d.mountpoint.as_str()).collect();
                    inner
                        .disk_free_baseline
                        .retain(|m, _| seen_mounts.contains(m.as_str()));
                } else {
                    inner.disk_free_baseline.clear();
                }
                for disk in alertable {
                    if enabled_rules.disk {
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
                    }
                    if enabled_rules.disk_temp
                        && let Some(disk_temp) = disk.temp.filter(|t| t.is_finite() && *t > 0.0)
                    {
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
                    if enabled_rules.disk_growth {
                        seen_keys.push(RuleKey {
                            metric: "disk_growth",
                            target: disk.mountpoint.clone(),
                        });
                        inner.eval_disk_growth(disk, wall_ms, mono_ms, &mut notifications);
                    }
                }
            }

            // Resolve active snapshot-sourced rules whose sensor/volume
            // disappeared (e.g. sleeping dGPU or unmounted drive), emitting a
            // recovery notice when appropriate while preserving cooldown state.
            inner.handle_unseen(
                |k| !matches!(k.metric, "probe" | "probe_tls" | "probe_slow"),
                &seen_keys,
                wall_ms,
                mono_ms,
                &mut notifications,
            );

            let settings = inner.config.alerts.clone();
            let summary = inner.summary();
            (notifications, settings, summary, inner.revision)
        };
        self.publish_summary(summary, revision);
        (notifications, settings)
    }

    /// Pure probe evaluation at explicit wall-clock and monotonic timestamps.
    pub fn evaluate_probes_at(
        &self,
        probes: &[ProbeResult],
        wall_ms: u64,
        mono_ms: u64,
    ) -> (Vec<AlertNotification>, AlertSettings) {
        let (notifications, settings, summary, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.last_probe_mono_ms = Some(mono_ms);
            if !inner.config.alerts.enabled {
                return (Vec::new(), inner.config.alerts.clone());
            }
            let cooldown_ms = inner.config.alerts.cooldown_seconds.saturating_mul(1000);
            let enabled_rules = inner.config.alerts.rules;
            let snoozed = inner.is_snoozed_at(mono_ms);
            let mut notifications = Vec::new();
            let mut seen_keys = Vec::with_capacity(probes.len() * 3);
            let mut seen_probe_targets: HashSet<String> = HashSet::with_capacity(probes.len());

            for probe in probes {
                // Key by (name, url) so duplicate probe labels never flap.
                let probe_target = format!("{}\0{}", probe.name, probe.url);
                seen_probe_targets.insert(probe_target.clone());
                if enabled_rules.probe {
                    let key = RuleKey {
                        metric: "probe",
                        target: probe_target.clone(),
                    };
                    seen_keys.push(key.clone());

                    if !probe.ok {
                        let detail = format_offline_probe_detail(probe);
                        let message = format!("Service {} is down ({detail})", probe.name);
                        let existing_id = inner.rules.get(&key).and_then(|r| r.active_incident_id);
                        if let Some(id) = existing_id {
                            if let Some(incident) = inner.find_incident_mut(id)
                                && incident.message != message
                            {
                                incident.message = message;
                                inner.mark_changed();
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
                                let notify = !snoozed
                                    && rule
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
                            inner.mark_changed();
                        }
                        if was_notified && !snoozed {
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
                }

                // HTTPS TLS leaf certificate expiry alerting (<= 14 d warning,
                // <= 3 d critical; resolves once renewed past 14 days).
                if enabled_rules.probe_tls {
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
                                    let new_peak = incident.peak.min(days as f64);
                                    let escalated = sev == AlertSeverity::Critical
                                        && incident.severity != AlertSeverity::Critical;
                                    if incident.message != message
                                        || (new_peak - incident.peak).abs() > f64::EPSILON
                                        || escalated
                                    {
                                        incident.message = message.clone();
                                        incident.peak = new_peak;
                                        if sev == AlertSeverity::Critical {
                                            incident.severity = AlertSeverity::Critical;
                                            incident.threshold = threshold;
                                        }
                                        inner.mark_changed();
                                    }
                                }
                                if sev == AlertSeverity::Critical
                                    && prev_sev == AlertSeverity::Warning
                                {
                                    let notify = !snoozed;
                                    if let Some(rule) = inner.rules.get_mut(&tls_key) {
                                        rule.active_severity = Some(AlertSeverity::Critical);
                                        if notify {
                                            rule.notified_active = true;
                                            rule.last_notified_mono_ms = Some(mono_ms);
                                        }
                                    }
                                    if notify {
                                        notifications.push(AlertNotification {
                                            kind: NotificationKind::Critical,
                                            title: format!(
                                                "TLS certificate critical: {}",
                                                probe.name
                                            ),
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
                                    let notify = !snoozed
                                        && rule.last_notified_mono_ms.is_none_or(|t| {
                                            mono_ms.saturating_sub(t) >= cooldown_ms
                                        });
                                    rule.active_incident_id = Some(id);
                                    rule.active_severity = Some(sev);
                                    rule.notified_active = notify;
                                    rule.last_subject =
                                        format!("TLS certificate for {}", probe.name);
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
                                inner.mark_changed();
                            }
                            if was_notified && !snoozed {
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

                // Sustained slow service probe warning (>= 800 ms for 2
                // consecutive sweeps; clears when < 700 ms or offline).
                if enabled_rules.probe_slow {
                    let slow_key = RuleKey {
                        metric: "probe_slow",
                        target: probe_target.clone(),
                    };
                    seen_keys.push(slow_key.clone());
                    if probe.ok && probe.latency_ms >= SLOW_PROBE_MS {
                        let streak = inner.slow_probe_streaks.entry(probe_target).or_insert(0);
                        *streak = streak.saturating_add(1);
                        if *streak >= SLOW_PROBE_CONSECUTIVE {
                            let message =
                                format!("Service {} is slow ({} ms)", probe.name, probe.latency_ms);
                            let existing_id = inner
                                .rules
                                .get(&slow_key)
                                .and_then(|r| r.active_incident_id);
                            if let Some(id) = existing_id {
                                if let Some(incident) = inner.find_incident_mut(id) {
                                    let next_peak = incident.peak.max(probe.latency_ms as f64);
                                    let next_msg = format!(
                                        "Service {} is slow (peak {} ms)",
                                        probe.name,
                                        next_peak.round() as u64
                                    );
                                    if next_peak > incident.peak || incident.message != next_msg {
                                        incident.peak = next_peak;
                                        incident.message = next_msg;
                                        inner.mark_changed();
                                    }
                                }
                            } else {
                                let id = inner.next_id;
                                inner.next_id = inner.next_id.wrapping_add(1).max(1);
                                let incident = Incident {
                                    id,
                                    metric: "probe_slow".into(),
                                    target: probe.name.clone(),
                                    severity: AlertSeverity::Warning,
                                    active: true,
                                    started_ms: wall_ms,
                                    resolved_ms: None,
                                    peak: probe.latency_ms as f64,
                                    threshold: SLOW_PROBE_MS as f64,
                                    unit: "ms".into(),
                                    message: message.clone(),
                                    top_processes: Vec::new(),
                                };
                                let should_notify = {
                                    let rule = inner.rules.entry(slow_key).or_default();
                                    let notify = !snoozed
                                        && rule.last_notified_mono_ms.is_none_or(|t| {
                                            mono_ms.saturating_sub(t) >= cooldown_ms
                                        });
                                    rule.active_incident_id = Some(id);
                                    rule.active_severity = Some(AlertSeverity::Warning);
                                    rule.notified_active = notify;
                                    rule.last_subject = format!("Slow service {}", probe.name);
                                    rule.last_display_target = probe.name.clone();
                                    if notify {
                                        rule.last_notified_mono_ms = Some(mono_ms);
                                    }
                                    notify
                                };
                                if should_notify {
                                    notifications.push(AlertNotification {
                                        kind: NotificationKind::Warning,
                                        title: format!("{} is slow", probe.name),
                                        body: message,
                                        metric: "probe_slow".into(),
                                        target: probe.name.clone(),
                                        value: probe.latency_ms as f64,
                                        threshold: SLOW_PROBE_MS as f64,
                                        unit: "ms".into(),
                                        top_processes: Vec::new(),
                                        timestamp_ms: wall_ms,
                                    });
                                }
                                inner.push_incident(incident);
                            }
                        }
                    } else if !probe.ok || probe.latency_ms < SLOW_PROBE_RECOVER_MS {
                        inner.slow_probe_streaks.remove(&probe_target);
                        if let Some(rule) = inner.rules.get_mut(&slow_key)
                            && let Some(id) = rule.active_incident_id.take()
                        {
                            let was_notified = rule.notified_active;
                            rule.active_severity = None;
                            rule.notified_active = false;
                            if let Some(incident) = inner.find_incident_mut(id) {
                                incident.active = false;
                                incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                                inner.mark_changed();
                            }
                            if was_notified && !snoozed && probe.ok {
                                notifications.push(AlertNotification {
                                    kind: NotificationKind::Resolved,
                                    title: format!("{} latency recovered", probe.name),
                                    body: format!(
                                        "Service {} responded in {} ms",
                                        probe.name, probe.latency_ms
                                    ),
                                    metric: "probe_slow".into(),
                                    target: probe.name.clone(),
                                    value: probe.latency_ms as f64,
                                    threshold: SLOW_PROBE_MS as f64,
                                    unit: "ms".into(),
                                    top_processes: Vec::new(),
                                    timestamp_ms: wall_ms,
                                });
                            }
                        }
                    }
                }
            }
            if enabled_rules.probe_slow {
                inner
                    .slow_probe_streaks
                    .retain(|target, _| seen_probe_targets.contains(target));
            } else {
                inner.slow_probe_streaks.clear();
            }

            inner.handle_unseen(
                |k| matches!(k.metric, "probe" | "probe_tls" | "probe_slow"),
                &seen_keys,
                wall_ms,
                mono_ms,
                &mut notifications,
            );

            let settings = inner.config.alerts.clone();
            let summary = inner.summary();
            (notifications, settings, summary, inner.revision)
        };
        self.publish_summary(summary, revision);
        (notifications, settings)
    }

    /// Returns the newest ``limit`` incidents (newest first) alongside the
    /// current active count, worst severity, and collector wall clock.
    pub fn response(&self, limit: usize) -> EventsResponse {
        let limit = limit.clamp(1, CAPACITY);
        let now_mono = self.now_mono_ms();
        let (response, revision) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let snoozed_until_ms = inner.active_snooze_wall_ms(now_mono);
            let summary = inner.summary();
            let events = inner.ring.iter().rev().take(limit).cloned().collect();
            (
                EventsResponse {
                    now_ms: now_unix_ms(),
                    active_count: summary.active_count,
                    severity: summary.level.as_str(),
                    snoozed_until_ms,
                    events,
                },
                inner.revision,
            )
        };
        self.publish_revision(revision);
        response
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
        let raw_auth = settings.webhook_authorization.trim_matches(' ');
        let webhook_auth =
            (!raw_auth.is_empty() && is_webhook_auth_valid(raw_auth)).then(|| raw_auth.to_string());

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
                let auth = webhook_auth.clone();
                let host = self.hostname.clone();
                handle.spawn(async move {
                    let _permit = permit;
                    if let Err(err) =
                        dispatch_webhook(&client, &url, auth.as_deref(), format, &host, &note).await
                    {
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
            if let Some(auth) = req.webhook_authorization {
                settings.webhook_authorization = auth.trim_matches(' ').to_string();
            }
        }
        let webhook_url = settings.webhook_url.trim();
        if !webhook_url.is_empty() && !is_web_address(webhook_url) {
            return Err(AlertTestError::Invalid(
                "The webhook address must start with http:// or https://.".into(),
            ));
        }
        let webhook_auth = settings.webhook_authorization.trim_matches(' ');
        if !webhook_auth.is_empty() {
            if webhook_auth.len() > MAX_WEBHOOK_AUTH_LEN {
                return Err(AlertTestError::Invalid(format!(
                    "The webhook authorisation header can't be longer than {MAX_WEBHOOK_AUTH_LEN} characters."
                )));
            }
            if !is_webhook_auth_valid(webhook_auth) {
                return Err(AlertTestError::Invalid(
                    "The webhook authorisation header must use printable ASCII characters without line breaks."
                        .into(),
                ));
            }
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
            let auth = (!webhook_auth.is_empty()).then_some(webhook_auth);
            dispatch_webhook(&client, webhook_url, auth, format, &self.hostname, &note)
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

    fn publish_revision(&self, revision: u64) {
        self.revision_tx.send_if_modified(|current| {
            if revision > *current {
                *current = revision;
                true
            } else {
                false
            }
        });
    }

    fn publish_summary(&self, summary: AlertStateSummary, revision: u64) {
        self.level.store(summary.level as u8, Ordering::Release);
        self.state_tx.send_if_modified(|current| {
            let changed = *current != summary;
            *current = summary;
            changed
        });
        self.publish_revision(revision);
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
    fn mark_changed(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    fn is_snoozed_at(&mut self, mono_ms: u64) -> bool {
        self.active_snooze_wall_ms(mono_ms).is_some()
    }

    fn active_snooze_wall_ms(&mut self, mono_ms: u64) -> Option<u64> {
        match self.snoozed_until_mono_ms {
            Some(until) if mono_ms < until => self.snoozed_until_wall_ms,
            Some(_) => {
                self.snoozed_until_mono_ms = None;
                self.snoozed_until_wall_ms = None;
                self.mark_changed();
                None
            }
            None => None,
        }
    }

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
        let mut any = false;
        for incident in &mut self.ring {
            if incident.active {
                incident.active = false;
                incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                any = true;
            }
        }
        self.rules.clear();
        self.net_err_prev.clear();
        self.slow_probe_streaks.clear();
        self.disk_free_baseline.clear();
        if any {
            self.mark_changed();
        }
    }

    /// Resolves active incidents and clears pending state/baselines for a
    /// single disabled rule without emitting a recovery notification.
    fn resolve_metric(&mut self, metric: &str, wall_ms: u64) {
        let mut any = false;
        for incident in &mut self.ring {
            if incident.active && incident.metric == metric {
                incident.active = false;
                incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                any = true;
            }
        }
        self.rules.retain(|k, _| k.metric != metric);
        match metric {
            "net_errors" => self.net_err_prev.clear(),
            "probe_slow" => self.slow_probe_streaks.clear(),
            "disk_growth" => self.disk_free_baseline.clear(),
            _ => {}
        }
        if any {
            self.mark_changed();
        }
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
                    let t = incident.threshold;
                    self.mark_changed();
                    t
                } else {
                    0.0
                };
                if was_notified && !subject.is_empty() && !self.is_snoozed_at(mono_ms) {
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
        self.mark_changed();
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
        let snoozed = self.is_snoozed_at(eval.mono_ms);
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
                        let notify = !snoozed;
                        rule.active_severity = Some(AlertSeverity::Critical);
                        if notify {
                            rule.notified_active = true;
                            rule.last_notified_mono_ms = Some(eval.mono_ms);
                        }
                        (RuleAction::Escalate { notify }, Some(id))
                    } else {
                        (RuleAction::UpdatePeak, Some(id))
                    }
                } else if eval.mono_ms.saturating_sub(since) >= sustain_ms {
                    let id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    let notify = !snoozed
                        && rule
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
                (RuleAction::Escalate { notify }, Some(id)) => {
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
                        let procs = incident.top_processes.clone();
                        let peak = incident.peak;
                        self.mark_changed();
                        (msg, procs, peak)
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
                    if notify {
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
                        self.mark_changed();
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
                    let t = incident.threshold;
                    self.mark_changed();
                    t
                } else {
                    eval.warning
                };
                if was_notified && !snoozed {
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

    /// Low-battery descending rule: <= 20% warning, <= 10% critical while
    /// discharging off AC; recovers on AC power or >= 25% charge.
    fn eval_low_battery(
        &mut self,
        bat: &crate::snapshot::Battery,
        wall_ms: u64,
        mono_ms: u64,
        notifications: &mut Vec<AlertNotification>,
    ) {
        const WARN_PCT: f64 = 20.0;
        const CRIT_PCT: f64 = 10.0;
        const RECOVER_PCT: f64 = 25.0;

        let key = RuleKey {
            metric: "battery",
            target: String::new(),
        };
        let sustain_ms = self.config.alerts.sustain_seconds.saturating_mul(1000);
        let cooldown_ms = self.config.alerts.cooldown_seconds.saturating_mul(1000);
        let snoozed = self.is_snoozed_at(mono_ms);
        let discharging = !bat.ac_plugged && bat.state.eq_ignore_ascii_case("discharging");
        let pct = round1(bat.percent.clamp(0.0, 100.0));

        let band = if !discharging {
            None
        } else if pct <= CRIT_PCT {
            Some((AlertSeverity::Critical, CRIT_PCT))
        } else if pct <= WARN_PCT {
            Some((AlertSeverity::Warning, WARN_PCT))
        } else {
            None
        };

        if let Some((severity, threshold)) = band {
            let (action, incident_id) = {
                let rule = self.rules.entry(key).or_default();
                let since = *rule.breach_since_mono_ms.get_or_insert(mono_ms);
                rule.last_subject = "Battery charge".into();
                rule.last_display_target.clear();
                if let Some(id) = rule.active_incident_id {
                    let escalated = rule.active_severity == Some(AlertSeverity::Warning)
                        && severity == AlertSeverity::Critical;
                    if escalated {
                        let notify = !snoozed;
                        rule.active_severity = Some(AlertSeverity::Critical);
                        if notify {
                            rule.notified_active = true;
                            rule.last_notified_mono_ms = Some(mono_ms);
                        }
                        (RuleAction::Escalate { notify }, Some(id))
                    } else {
                        (RuleAction::UpdatePeak, Some(id))
                    }
                } else if mono_ms.saturating_sub(since) >= sustain_ms {
                    let id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    let notify = !snoozed
                        && rule
                            .last_notified_mono_ms
                            .is_none_or(|t| mono_ms.saturating_sub(t) >= cooldown_ms);
                    rule.active_incident_id = Some(id);
                    rule.active_severity = Some(severity);
                    rule.notified_active = notify;
                    if notify {
                        rule.last_notified_mono_ms = Some(mono_ms);
                    }
                    (RuleAction::Open { notify }, Some(id))
                } else {
                    (RuleAction::Pending, None)
                }
            };
            let msg = format!(
                "Battery low at {}% (below {}%)",
                format_number(pct),
                format_number(threshold)
            );
            match (action, incident_id) {
                (RuleAction::Open { notify }, Some(id)) => {
                    self.push_incident(Incident {
                        id,
                        metric: "battery".into(),
                        target: String::new(),
                        severity,
                        active: true,
                        started_ms: wall_ms,
                        resolved_ms: None,
                        peak: pct,
                        threshold,
                        unit: "%".into(),
                        message: msg.clone(),
                        top_processes: Vec::new(),
                    });
                    if notify {
                        notifications.push(AlertNotification {
                            kind: severity_kind(severity),
                            title: format!("Battery {}", severity.as_str()),
                            body: msg,
                            metric: "battery".into(),
                            target: String::new(),
                            value: pct,
                            threshold,
                            unit: "%".into(),
                            top_processes: Vec::new(),
                            timestamp_ms: wall_ms,
                        });
                    }
                }
                (RuleAction::Escalate { notify }, Some(id)) => {
                    if let Some(incident) = self.find_incident_mut(id) {
                        incident.severity = AlertSeverity::Critical;
                        incident.threshold = threshold;
                        incident.peak = incident.peak.min(pct);
                        incident.message = msg.clone();
                        self.mark_changed();
                    }
                    if notify {
                        notifications.push(AlertNotification {
                            kind: NotificationKind::Critical,
                            title: "Battery critical".into(),
                            body: msg,
                            metric: "battery".into(),
                            target: String::new(),
                            value: pct,
                            threshold,
                            unit: "%".into(),
                            top_processes: Vec::new(),
                            timestamp_ms: wall_ms,
                        });
                    }
                }
                (RuleAction::UpdatePeak, Some(id)) => {
                    if let Some(incident) = self.find_incident_mut(id)
                        && pct < incident.peak
                    {
                        incident.peak = pct;
                        incident.message = msg;
                        self.mark_changed();
                    }
                }
                _ => {}
            }
        } else if !discharging || pct >= RECOVER_PCT {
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
                if let Some(incident) = self.find_incident_mut(id) {
                    incident.active = false;
                    incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                    self.mark_changed();
                }
                if was_notified && !snoozed {
                    let body = if bat.ac_plugged {
                        format!("AC power connected (battery at {}%)", format_number(pct))
                    } else {
                        format!("Battery charge recovered ({}%)", format_number(pct))
                    };
                    notifications.push(AlertNotification {
                        kind: NotificationKind::Resolved,
                        title: "Battery recovered".into(),
                        body,
                        metric: "battery".into(),
                        target: String::new(),
                        value: pct,
                        threshold: WARN_PCT,
                        unit: "%".into(),
                        top_processes: Vec::new(),
                        timestamp_ms: wall_ms,
                    });
                }
            }
        } else if let Some(rule) = self.rules.get_mut(&key)
            && rule.active_incident_id.is_none()
        {
            rule.breach_since_mono_ms = None;
        }
    }

    /// Fast-fill disk warning: tracks rolling free GiB per mountpoint and emits
    /// a warning when a volume >= 70% full is losing space fast enough to fill
    /// within ~60 minutes.
    fn eval_disk_growth(
        &mut self,
        disk: &DiskInfo,
        wall_ms: u64,
        mono_ms: u64,
        notifications: &mut Vec<AlertNotification>,
    ) {
        if !disk.free.is_finite() || !disk.percent.is_finite() {
            return;
        }
        let samples = self
            .disk_free_baseline
            .entry(disk.mountpoint.clone())
            .or_default();
        let should_push = samples
            .back()
            .is_none_or(|&(ts, _)| mono_ms.saturating_sub(ts) >= DISK_GROWTH_SAMPLE_MS);
        if should_push {
            if samples.len() >= DISK_GROWTH_MAX_SAMPLES {
                samples.pop_front();
            }
            samples.push_back((mono_ms, disk.free));
        }

        let projected_mins = samples.front().and_then(|&(old_mono, old_free)| {
            let span_ms = mono_ms.saturating_sub(old_mono);
            if span_ms < DISK_GROWTH_MIN_SPAN_MS || disk.free <= 0.0 {
                return None;
            }
            let dropped = old_free - disk.free;
            if dropped < DISK_GROWTH_MIN_DROP_GIB {
                return None;
            }
            let rate_per_min = dropped / (span_ms as f64 / 60_000.0);
            (rate_per_min > 0.0).then_some(disk.free / rate_per_min)
        });

        let key = RuleKey {
            metric: "disk_growth",
            target: disk.mountpoint.clone(),
        };
        let sustain_ms = self.config.alerts.sustain_seconds.saturating_mul(1000);
        let cooldown_ms = self.config.alerts.cooldown_seconds.saturating_mul(1000);
        let snoozed = self.is_snoozed_at(mono_ms);

        let filling_fast =
            disk.percent >= 70.0 && projected_mins.is_some_and(|m| m <= DISK_GROWTH_WARN_MINS);
        let recovered =
            disk.percent < 65.0 || projected_mins.is_none_or(|m| m > DISK_GROWTH_RECOVER_MINS);

        if filling_fast {
            let mins = round1(projected_mins.unwrap_or(0.0).max(1.0));
            let msg = format!(
                "Disk {} filling rapidly (~{} min to full, {:.1} GiB free)",
                disk.mountpoint,
                format_number(mins),
                disk.free
            );
            let (action, incident_id) = {
                let rule = self.rules.entry(key).or_default();
                let since = *rule.breach_since_mono_ms.get_or_insert(mono_ms);
                rule.last_subject = format!("Disk growth ({})", disk.mountpoint);
                rule.last_display_target = disk.mountpoint.clone();
                if let Some(id) = rule.active_incident_id {
                    (RuleAction::UpdatePeak, Some(id))
                } else if mono_ms.saturating_sub(since) >= sustain_ms {
                    let id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1).max(1);
                    let notify = !snoozed
                        && rule
                            .last_notified_mono_ms
                            .is_none_or(|t| mono_ms.saturating_sub(t) >= cooldown_ms);
                    rule.active_incident_id = Some(id);
                    rule.active_severity = Some(AlertSeverity::Warning);
                    rule.notified_active = notify;
                    if notify {
                        rule.last_notified_mono_ms = Some(mono_ms);
                    }
                    (RuleAction::Open { notify }, Some(id))
                } else {
                    (RuleAction::Pending, None)
                }
            };
            match (action, incident_id) {
                (RuleAction::Open { notify }, Some(id)) => {
                    self.push_incident(Incident {
                        id,
                        metric: "disk_growth".into(),
                        target: disk.mountpoint.clone(),
                        severity: AlertSeverity::Warning,
                        active: true,
                        started_ms: wall_ms,
                        resolved_ms: None,
                        peak: mins,
                        threshold: DISK_GROWTH_WARN_MINS,
                        unit: "m".into(),
                        message: msg.clone(),
                        top_processes: Vec::new(),
                    });
                    if notify {
                        notifications.push(AlertNotification {
                            kind: NotificationKind::Warning,
                            title: format!("Disk {} filling rapidly", disk.mountpoint),
                            body: msg,
                            metric: "disk_growth".into(),
                            target: disk.mountpoint.clone(),
                            value: mins,
                            threshold: DISK_GROWTH_WARN_MINS,
                            unit: "m".into(),
                            top_processes: Vec::new(),
                            timestamp_ms: wall_ms,
                        });
                    }
                }
                (RuleAction::UpdatePeak, Some(id)) => {
                    if let Some(incident) = self.find_incident_mut(id) {
                        let next_peak = incident.peak.min(mins);
                        if next_peak < incident.peak || incident.message != msg {
                            incident.peak = next_peak;
                            incident.message = msg;
                            self.mark_changed();
                        }
                    }
                }
                _ => {}
            }
        } else if recovered {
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
                if let Some(incident) = self.find_incident_mut(id) {
                    incident.active = false;
                    incident.resolved_ms = Some(wall_ms.max(incident.started_ms));
                    self.mark_changed();
                }
                if was_notified && !snoozed {
                    notifications.push(AlertNotification {
                        kind: NotificationKind::Resolved,
                        title: format!("Disk {} fill rate normalised", disk.mountpoint),
                        body: format!(
                            "Disk {} is no longer filling rapidly ({:.1} GiB free)",
                            disk.mountpoint, disk.free
                        ),
                        metric: "disk_growth".into(),
                        target: disk.mountpoint.clone(),
                        value: disk.free,
                        threshold: DISK_GROWTH_WARN_MINS,
                        unit: "GiB".into(),
                        top_processes: Vec::new(),
                        timestamp_ms: wall_ms,
                    });
                }
            }
        } else if let Some(rule) = self.rules.get_mut(&key)
            && rule.active_incident_id.is_none()
        {
            rule.breach_since_mono_ms = None;
        }
    }
}

enum RuleAction {
    Pending,
    Open { notify: bool },
    Escalate { notify: bool },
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

/// Formats an offline probe reason for incident messages and alerts, keeping
/// real transport/redirect errors intact even when a status code is present.
fn format_offline_probe_detail(probe: &ProbeResult) -> String {
    let expected = probe.expected_status.as_deref().filter(|s| !s.is_empty());
    let err = probe
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_mismatch_marker = match (expected, err) {
        (Some(exp), Some(e)) => e.strip_prefix("expected ").is_some_and(|rest| rest == exp),
        _ => false,
    };
    if let Some(e) = err
        && !is_mismatch_marker
    {
        return truncate_detail(e, 96);
    }
    match (probe.status_code, expected) {
        (Some(code), Some(exp)) => format!("HTTP {code}, expected {exp}"),
        (Some(code), None) => format!("HTTP {code}"),
        (None, _) => err
            .map(|e| truncate_detail(e, 96))
            .unwrap_or_else(|| "unreachable".into()),
    }
}

async fn dispatch_webhook(
    client: &reqwest::Client,
    url: &str,
    authorization: Option<&str>,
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
    if let Some(auth) = authorization
        && !auth.is_empty()
    {
        let mut value = reqwest::header::HeaderValue::from_str(auth).map_err(|_| {
            "The webhook authorisation header isn't a valid HTTP header value.".to_string()
        })?;
        value.set_sensitive(true);
        req = req.header(reqwest::header::AUTHORIZATION, value);
    }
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
                ..AlertSettings::default()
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
                    member_pids: Vec::new(),
                },
                ProcessCpu {
                    pid: 102,
                    username: "user".into(),
                    name: "rustc".into(),
                    mem: 300.0,
                    cpu: 120.0,
                    gpu: None,
                    count: None,
                    member_pids: Vec::new(),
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
                expected_status: None,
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
                expected_status: None,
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
                expected_status: None,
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

        // Custom expected_status mismatch surfaces both HTTP code and expectation.
        let mismatch = vec![ProbeResult {
            name: "Gateway".into(),
            url: "https://gw.example".into(),
            ok: false,
            status_code: Some(302),
            latency_ms: 40,
            error: Some("expected 200".into()),
            expected_status: Some("200".into()),
            tls_expiry_days: None,
            uptime_percent: None,
            history_ms: Vec::new(),
        }];
        let (notes, _) = engine.evaluate_probes_at(&mismatch, 92_000, 92_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].body,
            "Service Gateway is down (HTTP 302, expected 200)"
        );

        // Transport/redirect errors stay intact even when status_code or expected_status is set.
        let non_mismatch = vec![
            ProbeResult {
                name: "Loop".into(),
                url: "https://loop.example".into(),
                ok: false,
                status_code: Some(302),
                latency_ms: 80,
                error: Some("too many redirects".into()),
                expected_status: Some("302".into()),
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
            ProbeResult {
                name: "Timeout".into(),
                url: "https://timeout.example".into(),
                ok: false,
                status_code: None,
                latency_ms: 5000,
                error: Some("operation timed out".into()),
                expected_status: Some("200".into()),
                tls_expiry_days: None,
                uptime_percent: None,
                history_ms: Vec::new(),
            },
        ];
        let (notes, _) = engine.evaluate_probes_at(&non_mismatch, 122_000, 122_000);
        let crit: Vec<&AlertNotification> = notes
            .iter()
            .filter(|n| n.kind == NotificationKind::Critical)
            .collect();
        assert_eq!(crit.len(), 2);
        assert_eq!(crit[0].body, "Service Loop is down (too many redirects)");
        assert_eq!(
            crit[1].body,
            "Service Timeout is down (operation timed out)"
        );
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
                member_pids: Vec::new(),
            },
            Process {
                pid: 401,
                username: "user".into(),
                name: "rust-analyzer".into(),
                mem: f64::INFINITY,
                cpu: 2.0,
                gpu: None,
                count: None,
                member_pids: Vec::new(),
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
                    expected_status: None,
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
                    expected_status: None,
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
                expected_status: None,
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
                expected_status: None,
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

    #[test]
    fn snooze_suppresses_notifications_while_recording_incidents_and_expires() {
        let engine = engine_with(1, 0);
        let until = engine.snooze_at(Duration::from_secs(60), 10_000, 1_000);
        assert_eq!(until, Some(70_000));

        // Sustained breach during snooze opens in /events, emits zero notifications.
        engine.evaluate_snapshot_at(&snap_cpu(90.0, None), 10_000, 1_000);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(90.0, None), 12_000, 3_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 1);

        // Escalation to critical while snoozed still updates severity silently.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(98.0, None), 14_000, 5_000);
        assert!(notes.is_empty());
        assert_eq!(engine.level(), AlertLevel::Critical);

        // Recovery after snooze expires emits no bogus recovery notice because
        // onset/escalation was never notified.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(30.0, None), 80_000, 71_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 0);

        // New breach after snooze expiry notifies normally again.
        engine.evaluate_snapshot_at(&snap_cpu(90.0, None), 82_000, 73_000);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(90.0, None), 84_000, 75_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].kind, NotificationKind::Warning);

        // Manual resume via Duration::ZERO clears active snooze immediately.
        assert!(engine.snooze(Duration::from_secs(300)).is_some());
        assert!(engine.is_snoozed());
        assert!(engine.response(10).snoozed_until_ms.is_some());
        assert_eq!(engine.snooze(Duration::ZERO), None);
        assert!(!engine.is_snoozed());
        assert_eq!(engine.response(10).snoozed_until_ms, None);
    }

    #[test]
    fn wake_grace_suppresses_resume_spikes_and_clears_pending_breaches() {
        let engine = engine_with(5, 0);
        // Start a breach 4 s before sleep (1 s short of sustain).
        engine.evaluate_snapshot_at(&snap_cpu(92.0, None), 1_000, 1_000);
        engine.evaluate_snapshot_at(&snap_cpu(92.0, None), 5_000, 5_000);
        assert_eq!(engine.response(10).active_count, 0);

        // Host resumes at 5.5 s -> 15 s grace window (until 20.5 s).
        engine.note_system_resume_at(5_500);
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(99.0, None), 10_000, 10_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 0);

        // Even at 21 s (first tick after grace), pending breach was reset so
        // it needs a fresh 5 s sustain rather than firing immediately.
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(92.0, None), 21_000, 21_000);
        assert!(notes.is_empty());
        let (notes, _) = engine.evaluate_snapshot_at(&snap_cpu(92.0, None), 26_000, 26_000);
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn swap_low_battery_and_psi_rules_fire_and_recover() {
        let engine = engine_with(2, 0);
        let mut snap = snap_cpu(15.0, None);
        snap.mem.swap_total = 8.0;
        snap.mem.swap_used = 7.0;
        snap.mem.swap_percent = 87.5;
        snap.battery = Some(crate::snapshot::Battery {
            percent: 15.0,
            state: "Discharging".into(),
            ac_plugged: false,
            time_remaining_mins: Some(25),
        });
        snap.pressure = Some(crate::snapshot::Pressure {
            cpu_some_avg10: 32.0,
            mem_some_avg10: 0.0,
            mem_full_avg10: 4.0,
            io_some_avg10: 0.0,
            io_full_avg10: 55.0,
        });

        engine.evaluate_snapshot_at(&snap, 0, 0);
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 2_000, 2_000);
        // swap (warning), battery (warning), PSI CPU (warning), PSI I/O (critical).
        assert_eq!(notes.len(), 4, "got {notes:?}");
        assert!(notes.iter().any(|n| n.metric == "swap"));
        assert!(
            notes
                .iter()
                .any(|n| n.metric == "battery" && n.kind == NotificationKind::Warning)
        );
        assert!(
            notes
                .iter()
                .any(|n| n.metric == "pressure" && n.target == "CPU")
        );
        assert!(notes.iter().any(|n| n.metric == "pressure"
            && n.target == "I/O"
            && n.kind == NotificationKind::Critical));

        // Battery drops to 8% -> escalates to critical.
        snap.battery.as_mut().unwrap().percent = 8.0;
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 3_000, 3_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "battery");
        assert_eq!(notes[0].kind, NotificationKind::Critical);

        // Plug in AC, clear swap & PSI -> all 4 incidents resolve.
        snap.mem.swap_percent = 10.0;
        snap.battery = Some(crate::snapshot::Battery {
            percent: 12.0,
            state: "Charging".into(),
            ac_plugged: true,
            time_remaining_mins: None,
        });
        snap.pressure = Some(crate::snapshot::Pressure {
            cpu_some_avg10: 0.0,
            mem_some_avg10: 0.0,
            mem_full_avg10: 0.0,
            io_some_avg10: 0.0,
            io_full_avg10: 0.0,
        });
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 4_000, 4_000);
        assert_eq!(notes.len(), 4);
        assert!(notes.iter().all(|n| n.kind == NotificationKind::Resolved));
        assert_eq!(engine.response(10).active_count, 0);
    }

    #[test]
    fn network_error_rate_ignores_boot_counters_and_alerts_on_burst() {
        let engine = engine_with(2, 0);
        let mut snap = snap_cpu(10.0, None);
        snap.network_interfaces = vec![crate::snapshot::NetInterface {
            name: "eth0".into(),
            rx_bytes_per_sec: 1000,
            tx_bytes_per_sec: 1000,
            dropin: 5000,
            dropout: 200,
            error_in: 10,
            error_out: 0,
            speed_mbps: Some(1000),
        }];
        // First sample establishes baseline -> large boot counters must not alert.
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 0, 0);
        assert!(notes.is_empty());

        // Stable counters next ticks -> 0/s, no alert.
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 1_000, 1_000);
        assert!(notes.is_empty());

        // Burst of 10 drops/sec sustained for 2 s -> warning opens.
        for step in 1..=3u64 {
            snap.network_interfaces[0].dropin += 10;
            let t = 1_000 + step * 1_000;
            let (notes, _) = engine.evaluate_snapshot_at(&snap, t, t);
            if step == 3 {
                assert_eq!(notes.len(), 1);
                assert_eq!(notes[0].metric, "net_errors");
                assert_eq!(notes[0].target, "eth0");
                assert_eq!(notes[0].kind, NotificationKind::Warning);
            }
        }
    }

    #[test]
    fn slow_probe_alerts_after_two_consecutive_sweeps_and_recovers() {
        let engine = engine_with(10, 0);
        let probe = |ok: bool, latency_ms: u64| {
            vec![ProbeResult {
                name: "Docs".into(),
                url: "https://docs.example".into(),
                ok,
                status_code: ok.then_some(200),
                latency_ms,
                error: None,
                expected_status: None,
                tls_expiry_days: None,
                uptime_percent: Some(100.0),
                history_ms: Vec::new(),
            }]
        };
        // First slow sweep alone must not alert.
        let (notes, _) = engine.evaluate_probes_at(&probe(true, 950), 1_000, 1_000);
        assert!(notes.is_empty());

        // Second consecutive slow sweep opens warning.
        let (notes, _) = engine.evaluate_probes_at(&probe(true, 1_100), 31_000, 31_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "probe_slow");
        assert_eq!(notes[0].kind, NotificationKind::Warning);

        // Inside deadband (750 ms) stays active without notifying again.
        let (notes, _) = engine.evaluate_probes_at(&probe(true, 750), 61_000, 61_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 1);

        // Below 700 ms recovery floor -> resolves & notifies.
        let (notes, _) = engine.evaluate_probes_at(&probe(true, 180), 91_000, 91_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "probe_slow");
        assert_eq!(notes[0].kind, NotificationKind::Resolved);
        assert_eq!(engine.response(10).active_count, 0);
    }

    #[test]
    fn disk_growth_alerts_on_rapid_fill_and_recovers_when_rate_drops() {
        let engine = engine_with(2, 0);
        let disk_snap = |used: f64, free: f64| {
            let mut snap = snap_cpu(10.0, None);
            snap.disks = vec![DiskInfo {
                device: "/dev/nvme0n1p1".into(),
                mountpoint: "/data".into(),
                label: String::new(),
                fstype: "ext4".into(),
                total: 100.0,
                used,
                free,
                percent: used,
                io: None,
                temp: None,
            }];
            snap
        };

        // Baseline at t=0: 70% full (30 GiB free).
        engine.evaluate_snapshot_at(&disk_snap(70.0, 30.0), 0, 0);
        // 30 s later: 29 GiB free (span < 60 s -> not enough span yet).
        engine.evaluate_snapshot_at(&disk_snap(71.0, 29.0), 30_000, 30_000);
        // 60 s later: 28 GiB free -> losing 2 GiB/min, ~14 min to full -> breach starts.
        let (notes, _) = engine.evaluate_snapshot_at(&disk_snap(72.0, 28.0), 60_000, 60_000);
        assert!(notes.is_empty());
        // 2 s later (sustain satisfied): opens disk_growth warning (still < 80% disk usage!).
        let (notes, _) = engine.evaluate_snapshot_at(&disk_snap(72.1, 27.9), 62_000, 62_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "disk_growth");
        assert_eq!(notes[0].target, "/data");
        assert_eq!(notes[0].kind, NotificationKind::Warning);

        // Space freed back to 60% full -> resolves disk_growth cleanly.
        let (notes, _) = engine.evaluate_snapshot_at(&disk_snap(60.0, 40.0), 65_000, 65_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "disk_growth");
        assert_eq!(notes[0].kind, NotificationKind::Resolved);
    }

    #[test]
    fn revision_watch_bumps_on_incidents_and_snooze_without_spurious_state_watch_updates() {
        let engine = engine_with(5, 0);
        let mut rev_rx = engine.subscribe_revision();
        let mut state_rx = engine.state_watch();
        let _ = rev_rx.borrow_and_update();
        let _ = state_rx.borrow_and_update();

        // Idle evaluation does not bump revision or tray state.
        engine.evaluate_snapshot_at(&snap_cpu(20.0, None), 1_000, 1_000);
        assert!(!rev_rx.has_changed().unwrap());
        assert!(!state_rx.has_changed().unwrap());

        // Snoozing bumps revision (for compact UI) without triggering a tray badge rebuild.
        assert!(
            engine
                .snooze_at(Duration::from_secs(1800), 2_000, 2_000)
                .is_some()
        );
        assert!(rev_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();
        assert!(!state_rx.has_changed().unwrap());

        // Resuming bumps revision; resuming again while already unmuted is a no-op.
        assert_eq!(engine.snooze_at(Duration::ZERO, 3_000, 3_000), None);
        assert!(rev_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();
        assert_eq!(engine.snooze_at(Duration::ZERO, 4_000, 4_000), None);
        assert!(!rev_rx.has_changed().unwrap());

        // Sustained breach bumps both revision and tray state; recovery bumps both again.
        engine.evaluate_snapshot_at(&snap_cpu(98.0, None), 5_000, 5_000);
        engine.evaluate_snapshot_at(&snap_cpu(98.0, None), 10_000, 10_000);
        assert!(rev_rx.has_changed().unwrap());
        assert!(state_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();
        let _ = state_rx.borrow_and_update();

        // Peak climb bumps revision (so paused drawer sees updated peak) without
        // triggering a tray badge redraw.
        engine.evaluate_snapshot_at(&snap_cpu(99.5, None), 11_000, 11_000);
        assert!(rev_rx.has_changed().unwrap());
        assert!(!state_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();

        // A second alert escalating Warning -> Critical while CPU is already Critical
        // keeps AlertStateSummary at (Critical, 2) yet still bumps revision.
        let mut with_mem_warn = snap_cpu(99.5, None);
        with_mem_warn.mem.percent = 85.0;
        engine.evaluate_snapshot_at(&with_mem_warn, 12_000, 12_000);
        engine.evaluate_snapshot_at(&with_mem_warn, 17_000, 17_000);
        assert!(rev_rx.has_changed().unwrap());
        assert!(state_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();
        let _ = state_rx.borrow_and_update();

        let mut with_mem_crit = snap_cpu(99.5, None);
        with_mem_crit.mem.percent = 97.0;
        engine.evaluate_snapshot_at(&with_mem_crit, 18_000, 18_000);
        assert!(rev_rx.has_changed().unwrap());
        assert!(!state_rx.has_changed().unwrap());
        let _ = rev_rx.borrow_and_update();

        engine.evaluate_snapshot_at(&snap_cpu(15.0, None), 25_000, 25_000);
        assert!(rev_rx.has_changed().unwrap());
        assert!(state_rx.has_changed().unwrap());
    }

    #[test]
    fn per_rule_toggles_gate_evaluation_resolve_live_and_gate_background_probes() {
        let mut settings = AlertSettings {
            sustain_seconds: 2,
            cooldown_seconds: 0,
            ..AlertSettings::default()
        };
        settings.rules.cpu = false;
        let engine = AlertEngine::new(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );

        // CPU rule is disabled while memory remains enabled.
        let mut snap = snap_cpu(98.0, None);
        snap.mem.percent = 92.0;
        engine.evaluate_snapshot_at(&snap, 0, 0);
        let (notes, _) = engine.evaluate_snapshot_at(&snap, 2_000, 2_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "memory");
        assert_eq!(engine.response(10).active_count, 1);

        // Disabling ``memory`` live resolves its active incident immediately
        // without emitting a recovery webhook and bumps state + revision.
        let mut state_rx = engine.state_watch();
        let mut rev_rx = engine.subscribe_revision();
        let _ = state_rx.borrow_and_update();
        let _ = rev_rx.borrow_and_update();

        settings.rules.memory = false;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );
        assert_eq!(engine.response(10).active_count, 0);
        assert_eq!(engine.level(), AlertLevel::Ok);
        assert!(state_rx.has_changed().unwrap());
        assert!(rev_rx.has_changed().unwrap());

        // Disabling all three probe rules disables background probe sweeps.
        assert!(engine.should_run_background_probes(Duration::from_secs(28)));
        settings.rules.probe = false;
        settings.rules.probe_slow = false;
        settings.rules.probe_tls = false;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );
        assert!(!engine.should_run_background_probes(Duration::from_secs(28)));

        // Even an explicit probe evaluation opens no incidents while all three
        // probe rules are off.
        let failing_probe = vec![ProbeResult {
            name: "API".into(),
            url: "https://api.example.com".into(),
            ok: false,
            status_code: Some(503),
            latency_ms: 1_200,
            error: Some("service unavailable".into()),
            expected_status: None,
            tls_expiry_days: Some(2),
            uptime_percent: Some(0.0),
            history_ms: Vec::new(),
        }];
        let (notes, _) = engine.evaluate_probes_at(&failing_probe, 5_000, 5_000);
        assert!(notes.is_empty());
        assert_eq!(engine.response(10).active_count, 0);

        // Re-enabling only ``probe_tls`` allows background sweeps and TLS alerts.
        settings.rules.probe_tls = true;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );
        assert!(engine.should_run_background_probes(Duration::from_secs(0)));
        let (notes, _) = engine.evaluate_probes_at(&failing_probe, 6_000, 6_000);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].metric, "probe_tls");

        // Disabling a stateful rule (``probe_slow``) clears its active incident
        // and consecutive streak so re-enabling starts fresh from 0 streaks.
        settings.rules.probe_slow = true;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );
        let slow_ok = vec![ProbeResult {
            name: "API".into(),
            url: "https://api.example.com".into(),
            ok: true,
            status_code: Some(200),
            latency_ms: 950,
            error: None,
            expected_status: None,
            tls_expiry_days: None,
            uptime_percent: Some(100.0),
            history_ms: Vec::new(),
        }];
        engine.evaluate_probes_at(&slow_ok, 10_000, 10_000);
        let (notes, _) = engine.evaluate_probes_at(&slow_ok, 40_000, 40_000);
        assert!(notes.iter().any(|n| n.metric == "probe_slow"));
        settings.rules.probe_slow = false;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings.clone(),
        );
        assert!(
            engine
                .response(10)
                .events
                .iter()
                .all(|e| !(e.active && e.metric == "probe_slow"))
        );
        settings.rules.probe_slow = true;
        engine.configure(
            UsageThresholds::default(),
            TempThresholds::default(),
            settings,
        );
        // First slow sweep after re-enabling must NOT fire immediately (streak was cleared).
        let (notes, _) = engine.evaluate_probes_at(&slow_ok, 70_000, 70_000);
        assert!(notes.iter().all(|n| n.metric != "probe_slow"));
    }

    #[tokio::test]
    async fn webhook_authorization_is_sent_on_live_and_test_dispatches_and_redacted() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::mpsc;

        // Debug redaction on TestAlertRequest.
        let req = TestAlertRequest {
            desktop_notifications: Some(false),
            webhook_url: Some("https://ntfy.example.com/secret-topic".into()),
            webhook_format: Some("ntfy".into()),
            webhook_authorization: Some("Bearer tk_super_secret_99".into()),
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("secret-topic"));
        assert!(!dbg.contains("tk_super_secret_99"));
        assert!(dbg.contains("<redacted>"));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        let url = format!("http://127.0.0.1:{port}/ntfy");
        let engine = AlertEngine::new(
            UsageThresholds::default(),
            TempThresholds::default(),
            AlertSettings {
                enabled: true,
                desktop_notifications: false,
                sustain_seconds: 1,
                cooldown_seconds: 0,
                webhook_url: url.clone(),
                webhook_format: "ntfy".into(),
                webhook_authorization: "Bearer tk_saved_token".into(),
                rules: crate::config::AlertRules::default(),
            },
        );

        // 1. Live alert dispatch sends the saved Authorization header verbatim.
        let note = AlertNotification {
            kind: NotificationKind::Warning,
            title: "CPU usage warning".into(),
            body: "CPU stayed above 80%".into(),
            metric: "cpu".into(),
            target: String::new(),
            value: 88.0,
            threshold: 80.0,
            unit: "%".into(),
            top_processes: Vec::new(),
            timestamp_ms: 1_000,
        };
        let saved = AlertSettings {
            enabled: true,
            desktop_notifications: false,
            webhook_url: url.clone(),
            webhook_format: "ntfy".into(),
            webhook_authorization: "Bearer tk_saved_token".into(),
            ..AlertSettings::default()
        };
        engine.dispatch(vec![note], &saved);
        let live_raw = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            live_raw
                .lines()
                .any(|l| l.eq_ignore_ascii_case("authorization: Bearer tk_saved_token")),
            "missing saved Authorization header in:\n{live_raw}"
        );

        // 2. ``send_test(None)`` inherits the saved Authorization header.
        let inherited = engine.send_test(None).await.unwrap();
        assert_eq!(inherited, "Test alert sent to webhook.");
        let inherited_raw = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            inherited_raw
                .lines()
                .any(|l| l.eq_ignore_ascii_case("authorization: Bearer tk_saved_token")),
            "send_test(None) should inherit saved Authorization header:\n{inherited_raw}"
        );

        // 3. ``send_test`` forwards an unsaved Authorization override.
        let ok = engine
            .send_test(Some(TestAlertRequest {
                desktop_notifications: Some(false),
                webhook_url: Some(url.clone()),
                webhook_format: Some("ntfy".into()),
                webhook_authorization: Some("Bearer tk_override_token".into()),
            }))
            .await
            .unwrap();
        assert_eq!(ok, "Test alert sent to webhook.");
        let test_raw = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            test_raw
                .lines()
                .any(|l| l.eq_ignore_ascii_case("authorization: Bearer tk_override_token")),
            "missing override Authorization header in:\n{test_raw}"
        );

        // 4. Explicit empty ``webhook_authorization`` override omits the header.
        let cleared = engine
            .send_test(Some(TestAlertRequest {
                desktop_notifications: Some(false),
                webhook_url: Some(url.clone()),
                webhook_format: Some("ntfy".into()),
                webhook_authorization: Some(String::new()),
            }))
            .await
            .unwrap();
        assert_eq!(cleared, "Test alert sent to webhook.");
        let cleared_raw = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            !cleared_raw
                .lines()
                .any(|l| l.to_ascii_lowercase().starts_with("authorization:")),
            "empty override must omit Authorization header:\n{cleared_raw}"
        );

        // 5. Invalid header value (CRLF) is rejected before sending and never leaked.
        let err = engine
            .send_test(Some(TestAlertRequest {
                desktop_notifications: Some(false),
                webhook_url: Some(url),
                webhook_format: Some("ntfy".into()),
                webhook_authorization: Some("Bearer leaked_secret\r\nX-Evil: 1".into()),
            }))
            .await
            .unwrap_err();
        match err {
            AlertTestError::Invalid(msg) => {
                assert!(msg.contains("authorisation"));
                assert!(!msg.contains("leaked_secret"));
            }
            other => panic!("expected Invalid, got {other:?}"),
        }

        server.abort();
    }
}
