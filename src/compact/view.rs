//! Turns the collector's readings into what the compact window shows: the
//! wording of every figure, the rows of its two lists, and the history
//! its sparklines draw.
//!
//! The wording follows web/src/components/compact/ line for line, so the
//! native window and the web dashboard say the same thing in the same
//! way.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::spark::{self, Scale};
use crate::alerts::{AlertSeverity, EventsResponse, Incident, IncidentProcess};
use crate::config::{SparkSpan as ConfigSparkSpan, TempUnit as ConfigTempUnit, UsageBand};
use crate::history::{CAPACITY as HISTORY_CAPACITY, HistoryPoints};
use crate::native::ui::{
    Charts, CompactWindow, CpuCoreRow, DiskRow, GpuAdapterRow, IncidentRow, NetInterfaceRow,
    ProcessRow, ReadingBand, SecondaryDiskRow, ServiceRow, SparkCursor, SparkSpan as UiSparkSpan,
    TempUnit as UiTempUnit,
};
use crate::server::probes::ProbeResult;
use crate::snapshot::{DiskInfo, DiskIo, Gpu, Snapshot};
use crate::supervisor::Status;
use crate::updater::{UpdatePhase, UpdateSnapshot};

/// A response slower than this, in milliseconds, counts as slow (the web
/// dashboard's ``config.services.thresholds.slow``).
const SLOW_MS: u64 = 800;

/// Maximum number of incidents displayed inside the compact alerts drawer.
pub const COMPACT_INCIDENT_LIMIT: usize = 6;
/// Stable expansion key for the unnamed fallback primary Disk card when a
/// snapshot lists no individual partitions.
pub const PRIMARY_DISK_KEY: &str = "__primary__";
/// Swap utilisation warning and critical thresholds (matching ``alerts.rs``).
const SWAP_WARN_PERCENT: f64 = 80.0;
const SWAP_CRIT_PERCENT: f64 = 95.0;

/// Every graphics card Vigil can read from ``snapshot``, primary first,
/// falling back to ``snapshot.gpu`` for snapshots that populate only the
/// primary slot.
pub fn readable_gpus(snapshot: &Snapshot) -> Vec<&Gpu> {
    if !snapshot.gpus.is_empty() {
        snapshot.gpus.iter().collect()
    } else {
        snapshot.gpu.as_ref().into_iter().collect()
    }
}

/// Active GPU index clamped safely inside ``0..gpus.len()``.
pub fn clamped_gpu_index(requested: usize, count: usize) -> usize {
    if count == 0 {
        0
    } else {
        requested.min(count - 1)
    }
}

/// Converts a persisted config ``SparkSpan`` to the Slint UI enum.
pub fn config_to_ui_spark_span(span: ConfigSparkSpan) -> UiSparkSpan {
    match span {
        ConfigSparkSpan::OneMinute => UiSparkSpan::OneMinute,
        ConfigSparkSpan::FiveMinutes => UiSparkSpan::FiveMinutes,
        ConfigSparkSpan::FifteenMinutes => UiSparkSpan::FifteenMinutes,
    }
}

/// Converts a Slint UI ``SparkSpan`` back to the config enum.
pub fn ui_to_config_spark_span(span: UiSparkSpan) -> ConfigSparkSpan {
    match span {
        UiSparkSpan::OneMinute => ConfigSparkSpan::OneMinute,
        UiSparkSpan::FiveMinutes => ConfigSparkSpan::FiveMinutes,
        UiSparkSpan::FifteenMinutes => ConfigSparkSpan::FifteenMinutes,
    }
}

/// Converts a persisted config ``TempUnit`` to the Slint UI enum.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn config_to_ui_temp_unit(unit: ConfigTempUnit) -> UiTempUnit {
    match unit {
        ConfigTempUnit::Celsius => UiTempUnit::Celsius,
        ConfigTempUnit::Fahrenheit => UiTempUnit::Fahrenheit,
    }
}

/// Converts a Slint UI ``TempUnit`` back to the config enum.
pub fn ui_to_config_temp_unit(unit: UiTempUnit) -> ConfigTempUnit {
    match unit {
        UiTempUnit::Celsius => ConfigTempUnit::Celsius,
        UiTempUnit::Fahrenheit => ConfigTempUnit::Fahrenheit,
    }
}

/// The sparklines. ``ui/compact.slint`` knows each by a number (see
/// ``Series::index``).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Series {
    Cpu,
    Memory,
    /// Reads and writes of every disk together.
    DiskIo,
    Sent,
    Received,
    Gpu,
    /// CPU package temperature in degrees Celsius (sparse series).
    CpuTemp,
    /// Active GPU temperature in degrees Celsius (sparse series).
    GpuTemp,
    /// Reads and writes of one disk: the one on the Disk card this many
    /// down from the first.
    Disk(usize),
}

/// The number of the first disk's own series; the next disk's is one
/// more, and so on.
const FIRST_DISK: i32 = 100;

impl Series {
    fn index(self) -> i32 {
        match self {
            Series::Cpu => 0,
            Series::Memory => 1,
            Series::DiskIo => 2,
            Series::Sent => 3,
            Series::Received => 4,
            Series::Gpu => 5,
            Series::CpuTemp => 6,
            Series::GpuTemp => 7,
            Series::Disk(row) => FIRST_DISK + row as i32,
        }
    }

    fn from_index(index: i32) -> Option<Series> {
        if index >= FIRST_DISK {
            return Some(Series::Disk((index - FIRST_DISK) as usize));
        }
        [
            Series::Cpu,
            Series::Memory,
            Series::DiskIo,
            Series::Sent,
            Series::Received,
            Series::Gpu,
            Series::CpuTemp,
            Series::GpuTemp,
        ]
        .into_iter()
        .find(|series| series.index() == index)
    }

    fn is_sparse(self) -> bool {
        matches!(self, Series::CpuTemp | Series::GpuTemp)
    }
}

/// Public server status states mirrored in ``ui/compact.slint``.
mod server_state {
    pub const STOPPED: i32 = 0;
    pub const SERVING: i32 = 1;
    pub const ERROR: i32 = 2;
}

/// Formats the compact chrome's server status dot state and hover hint.
fn server_status_view(status: &Status, active_ws: usize) -> (i32, String) {
    if status.serving {
        let endpoint = status
            .listen
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                status
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let tip = match endpoint {
            Some(ep) => format!("Serving · {ep} · {active_ws} connected"),
            None => format!("Serving · {active_ws} connected"),
        };
        (server_state::SERVING, tip)
    } else if status
        .error
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty())
    {
        (server_state::ERROR, "Server error · Open Settings".into())
    } else {
        (
            server_state::STOPPED,
            "Server stopped · Open Settings".into(),
        )
    }
}

/// Reflects the public server's state and connected WebSocket count into the
/// compact title bar's quiet status dot. Skips property writes when unchanged
/// so idle ticks cause zero repaints.
pub fn show_server_status(ui: &CompactWindow, status: &Status, active_ws: usize) {
    let (state, tip) = server_status_view(status, active_ws);
    if ui.get_server_state() != state {
        ui.set_server_state(state);
    }
    if ui.get_server_tip().as_str() != tip {
        ui.set_server_tip(tip.into());
    }
}

/// Reflects an actionable update (available, downloading, or verified & ready)
/// into the compact window's slim top banner. Hidden when up to date or skipped.
pub fn show_update(ui: &CompactWindow, snapshot: &UpdateSnapshot) {
    if !snapshot.has_actionable_update() {
        ui.set_update_banner_text(SharedString::default());
        ui.set_update_banner_action(SharedString::default());
        ui.set_update_banner_ready(false);
        return;
    }

    let version = snapshot
        .release
        .as_ref()
        .map(|r| r.version.as_str())
        .or_else(|| snapshot.staged.as_ref().map(|s| s.version.as_str()))
        .unwrap_or_default();

    let (text, action, ready) = match snapshot.phase {
        UpdatePhase::Available => (format!("Update v{version} available"), "Review", false),
        UpdatePhase::Downloading => {
            let suffix = snapshot
                .progress
                .and_then(|p| {
                    let total = p.total_bytes.filter(|&t| t > 0)?;
                    let pct =
                        ((p.downloaded_bytes as f64 / total as f64) * 100.0).clamp(0.0, 100.0);
                    Some(format!(" ({pct:.0}%)"))
                })
                .unwrap_or_default();
            (format!("Downloading v{version}…{suffix}"), "View", false)
        }
        UpdatePhase::Ready => (format!("Vigil v{version} ready"), "Install", true),
        UpdatePhase::Installing => (format!("Installing v{version}…"), "", true),
        _ => (String::new(), "", false),
    };

    ui.set_update_banner_text(text.into());
    ui.set_update_banner_action(action.into());
    ui.set_update_banner_ready(ready);
}

fn valid_temp(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw
    } else {
        f64::NAN
    }
}

/// Up to ``HISTORY_CAPACITY`` (900) readings, oldest first — up to 15 minutes
/// at the default 1 s tick rate — sliced to the active ``1m`` / ``5m`` /
/// ``15m`` span for drawing and hover inspection.
#[derive(Default)]
pub struct History {
    ts_ms: Vec<u64>,
    cpu: Vec<f64>,
    cpu_temp: Vec<f64>,
    memory: Vec<f64>,
    disk_io: Vec<f64>,
    sent: Vec<f64>,
    received: Vec<f64>,
    gpu: Vec<f64>,
    gpu_temp: Vec<f64>,
    /// Per-adapter ``(usage, temp)`` history for secondary GPUs (``gpus[1..]``).
    extra_gpus: Vec<(Vec<f64>, Vec<f64>)>,
    /// Number of readable GPUs in the most recent snapshot.
    gpu_count: usize,
    selected_gpu: usize,
    span: ConfigSparkSpan,
    /// Display unit used when formatting sparkline temperature inspection tooltips.
    /// The underlying history rings remain canonical in degrees Celsius.
    temp_unit: ConfigTempUnit,
    /// Each shown disk's own reads and writes, by its mount point, in
    /// the order of the Disk cards.
    disks: Vec<(String, Vec<f64>)>,
    /// Monotonic synthetic clock (ms) used when ``remember`` is called without
    /// a wall timestamp (such as in headless tests).
    synthetic_ts_ms: u64,
}

impl History {
    /// Selects which GPU index drives ``Series::Gpu`` and ``Series::GpuTemp``
    /// (``0`` = primary).
    pub fn set_selected_gpu(&mut self, index: usize) {
        self.selected_gpu = index;
    }

    /// Selects the active sparkline time span (``1m`` / ``5m`` / ``15m``).
    pub fn set_span(&mut self, span: ConfigSparkSpan) {
        self.span = span;
    }

    /// Selects the display temperature unit for temperature sparkline tooltips.
    pub fn set_temp_unit(&mut self, unit: ConfigTempUnit) {
        self.temp_unit = unit;
    }

    /// Number of sample slots displayed in the active sparkline span.
    pub fn slots(&self) -> usize {
        self.span.points()
    }

    /// Hydrate the sparkline series from the sampler's shared history ring
    /// when the compact window opens or resumes from pause. Returns ``true``
    /// if at least one sample was loaded.
    pub fn seed(&mut self, points: &HistoryPoints, snapshot: &Snapshot) -> bool {
        if points.ts_ms.is_empty() {
            return false;
        }
        let take_u64_ts = |src: &[u64]| -> Vec<u64> {
            let skip = src.len().saturating_sub(HISTORY_CAPACITY);
            src[skip..].to_vec()
        };
        let take_f32 = |src: &[f32]| -> Vec<f64> {
            let skip = src.len().saturating_sub(HISTORY_CAPACITY);
            src[skip..]
                .iter()
                .map(|&v| if v.is_finite() { f64::from(v) } else { 0.0 })
                .collect()
        };
        let take_u64 = |src: &[u64]| -> Vec<f64> {
            let skip = src.len().saturating_sub(HISTORY_CAPACITY);
            src[skip..].iter().map(|&v| v as f64).collect()
        };
        let take_opt_f32 = |src: &[Option<f32>]| -> Vec<f64> {
            let skip = src.len().saturating_sub(HISTORY_CAPACITY);
            src[skip..]
                .iter()
                .map(|g| g.filter(|v| v.is_finite()).map_or(0.0, f64::from))
                .collect()
        };
        let take_opt_temp = |src: &[Option<f32>]| -> Vec<f64> {
            let skip = src.len().saturating_sub(HISTORY_CAPACITY);
            src[skip..]
                .iter()
                .map(|t| {
                    t.filter(|v| v.is_finite() && *v > 0.0)
                        .map_or(f64::NAN, f64::from)
                })
                .collect()
        };

        self.ts_ms = take_u64_ts(&points.ts_ms);
        self.synthetic_ts_ms = self.ts_ms.last().copied().unwrap_or(0);
        self.cpu = take_f32(&points.cpu);
        self.cpu_temp = take_opt_temp(&points.cpu_temp);
        self.memory = take_f32(&points.mem_percent);
        let io_len = points
            .disk_read
            .len()
            .min(points.disk_write.len())
            .min(HISTORY_CAPACITY);
        let read_tail = &points.disk_read[points.disk_read.len() - io_len..];
        let write_tail = &points.disk_write[points.disk_write.len() - io_len..];
        self.disk_io = read_tail
            .iter()
            .zip(write_tail.iter())
            .map(|(&r, &w)| r.saturating_add(w) as f64)
            .collect();
        self.sent = take_u64(&points.tx);
        self.received = take_u64(&points.rx);
        self.gpu = take_opt_f32(&points.gpu);
        self.gpu_temp = take_opt_temp(&points.gpu_temp);
        self.extra_gpus = points
            .extra_gpus
            .iter()
            .map(|extra| (take_opt_f32(&extra.usage), take_opt_temp(&extra.temp)))
            .collect();
        self.gpu_count = readable_gpus(snapshot).len();

        let shown = shown_disks(snapshot);
        self.disks = shown
            .iter()
            .map(|disk| {
                let series = points
                    .disks
                    .get(&disk.mountpoint)
                    .map(|s| take_u64(s))
                    .unwrap_or_default();
                (disk.mountpoint.clone(), series)
            })
            .collect();
        true
    }

    /// Appends one snapshot with a deterministic ``+1000 ms`` synthetic step
    /// (for unit and headless preview tests).
    #[cfg_attr(windows, allow(dead_code))]
    pub fn remember(&mut self, snapshot: &Snapshot) {
        self.synthetic_ts_ms = self.synthetic_ts_ms.saturating_add(1_000);
        self.remember_at(self.synthetic_ts_ms, snapshot);
    }

    /// Appends one snapshot stamped at ``ts_ms`` (Unix milliseconds) in O(1)
    /// without locking the shared ``HistoryStore``.
    pub fn remember_at(&mut self, ts_ms: u64, snapshot: &Snapshot) {
        let keep = |series: &mut Vec<f64>, value: f64| {
            series.push(if value.is_finite() { value } else { 0.0 });
            if series.len() > HISTORY_CAPACITY {
                series.drain(..series.len() - HISTORY_CAPACITY);
            }
        };
        let keep_sparse = |series: &mut Vec<f64>, value: f64| {
            series.push(valid_temp(value));
            if series.len() > HISTORY_CAPACITY {
                series.drain(..series.len() - HISTORY_CAPACITY);
            }
        };

        let ts = self
            .ts_ms
            .last()
            .copied()
            .map_or(ts_ms, |last| last.max(ts_ms));
        self.ts_ms.push(ts);
        if self.ts_ms.len() > HISTORY_CAPACITY {
            self.ts_ms.drain(..self.ts_ms.len() - HISTORY_CAPACITY);
        }
        self.synthetic_ts_ms = self.synthetic_ts_ms.max(ts);

        keep(&mut self.cpu, snapshot.cpu.usage);
        keep_sparse(&mut self.cpu_temp, snapshot.cpu.temp);
        keep(&mut self.memory, snapshot.mem.percent);
        keep(
            &mut self.disk_io,
            snapshot
                .disk_io
                .read_bytes_per_sec
                .saturating_add(snapshot.disk_io.write_bytes_per_sec) as f64,
        );
        keep(&mut self.sent, snapshot.network.tx_bytes_per_sec as f64);
        keep(&mut self.received, snapshot.network.rx_bytes_per_sec as f64);

        let gpus = readable_gpus(snapshot);
        self.gpu_count = gpus.len();
        keep(&mut self.gpu, gpus.first().map_or(0.0, |gpu| gpu.usage));
        keep_sparse(
            &mut self.gpu_temp,
            gpus.first().map_or(f64::NAN, |gpu| gpu.temp),
        );
        let extra_count = gpus.len().saturating_sub(1);
        self.extra_gpus.truncate(extra_count);
        for (idx, gpu) in gpus.iter().skip(1).enumerate() {
            if idx >= self.extra_gpus.len() {
                self.extra_gpus.push((Vec::new(), Vec::new()));
            }
            keep(&mut self.extra_gpus[idx].0, gpu.usage);
            keep_sparse(&mut self.extra_gpus[idx].1, gpu.temp);
        }

        // A disk keeps its line wherever its card moves to; one that is
        // taken away loses it, and starts again if it comes back.
        let shown = shown_disks(snapshot);
        let mut disks = Vec::with_capacity(shown.len());
        for disk in &shown {
            let mut series = self
                .disks
                .iter_mut()
                .find(|(mountpoint, _)| *mountpoint == disk.mountpoint)
                .map(|(_, series)| std::mem::take(series))
                .unwrap_or_default();
            keep(
                &mut series,
                disk_throughput(disk, &shown, snapshot).unwrap_or(0.0),
            );
            disks.push((disk.mountpoint.clone(), series));
        }
        self.disks = disks;
    }

    fn visible(values: &[f64], slots: usize) -> &[f64] {
        &values[values.len().saturating_sub(slots)..]
    }

    fn has_valid_temp_curve(values: &[f64], slots: usize) -> bool {
        Self::visible(values, slots)
            .iter()
            .filter(|v| v.is_finite() && **v > 0.0)
            .take(2)
            .count()
            >= 2
    }

    /// Whether the CPU card has at least two valid temperature readings in
    /// the active sparkline span.
    pub fn has_cpu_temp_series(&self) -> bool {
        Self::has_valid_temp_curve(&self.cpu_temp, self.slots())
    }

    /// Whether the currently selected GPU card has at least two valid
    /// temperature readings in the active sparkline span.
    pub fn has_gpu_temp_series(&self) -> bool {
        self.gpu_count > 0 && Self::has_valid_temp_curve(self.active_gpu_temp(), self.slots())
    }

    fn active_gpu_usage(&self) -> &[f64] {
        let idx = clamped_gpu_index(self.selected_gpu, self.gpu_count);
        if idx == 0 {
            &self.gpu
        } else {
            self.extra_gpus
                .get(idx - 1)
                .map_or(&[], |(usage, _)| usage.as_slice())
        }
    }

    fn active_gpu_temp(&self) -> &[f64] {
        let idx = clamped_gpu_index(self.selected_gpu, self.gpu_count);
        if idx == 0 {
            &self.gpu_temp
        } else {
            self.extra_gpus
                .get(idx - 1)
                .map_or(&[], |(_, temp)| temp.as_slice())
        }
    }

    fn of(&self, series: Series) -> &[f64] {
        match series {
            Series::Cpu => &self.cpu,
            Series::CpuTemp => &self.cpu_temp,
            Series::Memory => &self.memory,
            Series::DiskIo => &self.disk_io,
            Series::Sent => &self.sent,
            Series::Received => &self.received,
            Series::Gpu => self.active_gpu_usage(),
            Series::GpuTemp => self.active_gpu_temp(),
            Series::Disk(row) => self.disks.get(row).map_or(&[], |(_, series)| series),
        }
    }

    #[cfg(test)]
    fn visible_of(&self, series: Series) -> &[f64] {
        Self::visible(self.of(series), self.slots())
    }

    /// The top of the scale ``series`` is drawn against over its currently
    /// visible span. Sent and received share a box, so they share a scale.
    fn top(&self, series: Series) -> f64 {
        let slots = self.slots();
        match series {
            Series::Cpu => Scale::AtLeast(25.0).top(&[Self::visible(&self.cpu, slots)]),
            Series::Gpu => {
                Scale::AtLeast(25.0).top(&[Self::visible(self.active_gpu_usage(), slots)])
            }
            Series::CpuTemp => Scale::AtLeast(100.0).top(&[Self::visible(&self.cpu_temp, slots)]),
            Series::GpuTemp => {
                Scale::AtLeast(100.0).top(&[Self::visible(self.active_gpu_temp(), slots)])
            }
            Series::Memory => Scale::Top(100.0).top(&[]),
            Series::DiskIo | Series::Disk(_) => {
                Scale::AtLeast(1024.0 * 1024.0).top(&[Self::visible(self.of(series), slots)])
            }
            Series::Sent | Series::Received => Scale::AtLeast(64.0 * 1024.0).top(&[
                Self::visible(&self.sent, slots),
                Self::visible(&self.received, slots),
            ]),
        }
    }

    /// Formats the floating hover readout pill for ``primary`` (and optional
    /// companion ``secondary``) at normalised cursor ``ratio``.
    fn format_inspection(&self, primary: Series, secondary: Option<Series>, ratio: f32) -> String {
        let slots = self.slots();
        let top = self.top(primary);
        let Some(hit) = spark::inspect(
            self.of(primary),
            &self.ts_ms,
            slots,
            primary.is_sparse(),
            top,
            100.0,
            26.0,
            ratio,
        ) else {
            return String::new();
        };
        let age = spark::format_age(hit.age_ms);
        let gpu_label = || {
            if self.gpu_count > 1 {
                format!(
                    "GPU #{}",
                    clamped_gpu_index(self.selected_gpu, self.gpu_count)
                )
            } else {
                "GPU".to_string()
            }
        };

        match primary {
            Series::Cpu => format!(
                "CPU {:.1}% ({age}) · avg {:.1}% · peak {:.1}%",
                hit.value, hit.avg, hit.peak
            ),
            Series::CpuTemp => format!(
                "CPU {:.0} {} ({age}) · avg {:.0} · peak {:.0} {}",
                self.temp_unit.convert(hit.value),
                self.temp_unit.symbol(),
                self.temp_unit.convert(hit.avg),
                self.temp_unit.convert(hit.peak),
                self.temp_unit.symbol()
            ),
            Series::Gpu => format!(
                "{} {:.1}% ({age}) · avg {:.1}% · peak {:.1}%",
                gpu_label(),
                hit.value,
                hit.avg,
                hit.peak
            ),
            Series::GpuTemp => format!(
                "{} {:.0} {} ({age}) · avg {:.0} · peak {:.0} {}",
                gpu_label(),
                self.temp_unit.convert(hit.value),
                self.temp_unit.symbol(),
                self.temp_unit.convert(hit.avg),
                self.temp_unit.convert(hit.peak),
                self.temp_unit.symbol()
            ),
            Series::Memory => format!(
                "RAM {:.1}% ({age}) · avg {:.1}% · peak {:.1}%",
                hit.value, hit.avg, hit.peak
            ),
            Series::DiskIo => format!("DISK {} ({age}) · peak {}", rate(hit.value), rate(hit.peak)),
            Series::Disk(row) => {
                let label = self
                    .disks
                    .get(row)
                    .map(|(mp, _)| {
                        let trimmed = mp.trim_end_matches('\\');
                        if trimmed.is_empty() {
                            mp.as_str()
                        } else {
                            trimmed
                        }
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or("DISK");
                format!(
                    "{label} {} ({age}) · peak {}",
                    rate(hit.value),
                    rate(hit.peak)
                )
            }
            Series::Received => {
                let rx = rate(hit.value);
                let peak_rx = rate(hit.peak);
                if secondary == Some(Series::Sent)
                    && let Some((tx_val, _)) = spark::sample_at(
                        self.of(Series::Sent),
                        slots,
                        false,
                        top,
                        26.0,
                        hit.sample_index,
                    )
                {
                    format!("↓ {rx} ↑ {} ({age}) · peak ↓ {peak_rx}", rate(tx_val))
                } else {
                    format!("↓ {rx} ({age}) · peak ↓ {peak_rx}")
                }
            }
            Series::Sent => format!("↑ {} ({age}) · peak ↑ {}", rate(hit.value), rate(hit.peak)),
        }
    }
}

/// Keeps the compact window's temperature-curve availability flags in sync
/// with ``history`` without causing repaints when nothing changed.
pub fn sync_spark_state(ui: &CompactWindow, history: &History) {
    let cpu_temp = history.has_cpu_temp_series();
    let gpu_temp = history.has_gpu_temp_series();
    let any_temp = cpu_temp || gpu_temp;
    if ui.get_cpu_has_temp_series() != cpu_temp {
        ui.set_cpu_has_temp_series(cpu_temp);
    }
    if ui.get_gpu_has_temp_series() != gpu_temp {
        ui.set_gpu_has_temp_series(gpu_temp);
    }
    if ui.get_has_temp_history() != any_temp {
        ui.set_has_temp_history(any_temp);
    }
}

/// Has the layout ask ``history`` for its sparklines: rendered into a single
/// native-DPI bitmap per card, plus hover cursor and inspection readouts over
/// the full undecimated visible window.
pub fn draw_from(ui: &CompactWindow, history: &Rc<RefCell<History>>) {
    let charts = ui.global::<Charts>();
    charts.on_render({
        let history = history.clone();
        move |series, series_2, _revision, width, height, scale, primary_color, secondary_color| {
            if !width.is_finite()
                || !height.is_finite()
                || !scale.is_finite()
                || width <= 0.0
                || height <= 0.0
                || scale <= 0.0
            {
                return Image::default();
            }
            let (width, height) = (
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            );
            let Some(primary) = Series::from_index(series) else {
                return Image::default();
            };
            let history = history.borrow();
            let secondary = Series::from_index(series_2).map(|s2| history.of(s2));
            let picture = spark::render(&spark::RenderSpec {
                primary: history.of(primary),
                secondary,
                slots: history.slots(),
                sparse: primary.is_sparse(),
                top: history.top(primary),
                width,
                height,
                scale,
                primary_rgb: [
                    primary_color.red(),
                    primary_color.green(),
                    primary_color.blue(),
                ],
                secondary_rgb: [
                    secondary_color.red(),
                    secondary_color.green(),
                    secondary_color.blue(),
                ],
            });
            if picture.is_empty() {
                return Image::default();
            }
            Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &picture, width, height,
            ))
        }
    });
    charts.on_cursor({
        let history = history.clone();
        move |series, series_2, _revision, width, height, ratio| {
            let Some(primary) = Series::from_index(series) else {
                return SparkCursor::default();
            };
            let history = history.borrow();
            let slots = history.slots();
            let top = history.top(primary);
            let Some(hit) = spark::inspect(
                history.of(primary),
                &history.ts_ms,
                slots,
                primary.is_sparse(),
                top,
                width,
                height,
                ratio,
            ) else {
                return SparkCursor::default();
            };
            let secondary = Series::from_index(series_2).and_then(|s2| {
                spark::sample_at(
                    history.of(s2),
                    slots,
                    s2.is_sparse(),
                    top,
                    height,
                    hit.sample_index,
                )
            });
            SparkCursor {
                valid: true,
                x: hit.x,
                y: hit.y,
                has_y2: secondary.is_some(),
                y2: secondary.map_or(0.0, |(_, y2)| y2),
            }
        }
    });
    charts.on_inspect({
        let history = history.clone();
        move |series, series_2, _revision, ratio| {
            let Some(primary) = Series::from_index(series) else {
                return SharedString::new();
            };
            let secondary = Series::from_index(series_2);
            history
                .borrow()
                .format_inspection(primary, secondary, ratio)
                .into()
        }
    });
}

/// Shows ``snapshot``'s readings (with all Disk cards collapsed unless the
/// caller passes expanded disk keys via ``show_with_disks``).
#[cfg_attr(windows, allow(dead_code))]
pub fn show(ui: &CompactWindow, snapshot: &Snapshot) {
    show_with_disks(ui, snapshot, &[]);
}

/// Shows ``snapshot``'s readings along with any expanded Disk I/O drawers.
pub fn show_with_disks(ui: &CompactWindow, snapshot: &Snapshot, expanded_disks: &[String]) {
    let distro = snapshot.platform.distro.trim();
    ui.set_platform_is_windows(distro.to_lowercase().contains("windows"));
    ui.set_platform_name(
        if distro.is_empty() {
            "PLATFORM".into()
        } else {
            distro.to_uppercase()
        }
        .into(),
    );
    ui.set_kernel(or_dash(&snapshot.platform.kernel).into());
    ui.set_uptime(or_dash(&short_uptime(&snapshot.uptime)).into());

    let thresholds = &snapshot.usage_thresholds;
    let temp_thresholds = &snapshot.temp_thresholds;
    ui.set_cpu_value(percent(snapshot.cpu.usage).into());
    ui.set_cpu_share(clamp_share(snapshot.cpu.usage));
    ui.set_cpu_band(reading_band(thresholds.cpu.band(snapshot.cpu.usage)));
    ui.set_cpu_name(snapshot.cpu.name.as_str().into());
    ui.set_cpu_detail(
        cpu_detail(
            snapshot.cpu.freq,
            snapshot.cpu.cores,
            snapshot.cpu.physical_cores,
        )
        .into(),
    );
    let temp_unit = ui_to_config_temp_unit(ui.get_temp_unit());
    if snapshot.cpu.temp > 0.0 && snapshot.cpu.temp.is_finite() {
        ui.set_cpu_temperature(temp_unit.format_whole(snapshot.cpu.temp).into());
        ui.set_hud_cpu_temp(temp_unit.format_compact(snapshot.cpu.temp).into());
        ui.set_cpu_temperature_band(reading_band(temp_thresholds.cpu.band(snapshot.cpu.temp)));
    } else {
        ui.set_cpu_temperature(SharedString::new());
        ui.set_hud_cpu_temp(SharedString::new());
    }
    let temp_source = snapshot
        .cpu
        .temp_source
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    if ui.get_cpu_temp_source().as_str() != temp_source {
        ui.set_cpu_temp_source(temp_source.into());
    }
    ui.set_cpu_has_cores(!snapshot.cpu.per_core.is_empty());
    if ui.get_show_cpu() && ui.get_cpu_cores_open() {
        show_cpu_cores(ui, snapshot);
    }

    show_gpu(ui, snapshot);

    let memory = Usage::of(snapshot.mem.used, snapshot.mem.total, snapshot.mem.free);
    ui.set_memory_value(percent(snapshot.mem.percent).into());
    ui.set_memory_band(reading_band(thresholds.memory.band(snapshot.mem.percent)));
    ui.set_memory_name(
        memory_name(
            &snapshot.mem.kind,
            &snapshot.mem.manufacturer,
            snapshot.mem.speed_mts,
        )
        .into(),
    );
    let slots = memory_slots(snapshot.mem.slots_used, snapshot.mem.slots_total);
    if ui.get_memory_slots().as_str() != slots {
        ui.set_memory_slots(slots.into());
    }
    ui.set_memory_share(clamp_share(snapshot.mem.percent));
    let (mem_detail, mem_swap, mem_swap_band) = memory_detail_and_swap(
        &memory,
        snapshot.mem.swap_total,
        snapshot.mem.swap_used,
        snapshot.mem.swap_percent,
    );
    ui.set_memory_detail(mem_detail.into());
    ui.set_memory_swap(mem_swap.into());
    ui.set_memory_swap_band(mem_swap_band);

    show_disks(ui, snapshot, expanded_disks);

    ui.set_network_down(format!("↓ {}", rate(snapshot.network.rx_bytes_per_sec as f64)).into());
    ui.set_network_up(format!("↑ {}", rate(snapshot.network.tx_bytes_per_sec as f64)).into());
    ui.set_hud_net_down(
        format!("↓{}", short_rate(snapshot.network.rx_bytes_per_sec as f64)).into(),
    );
    ui.set_hud_net_up(format!("↑{}", short_rate(snapshot.network.tx_bytes_per_sec as f64)).into());
    let total_disk_io = snapshot
        .disk_io
        .read_bytes_per_sec
        .saturating_add(snapshot.disk_io.write_bytes_per_sec);
    ui.set_hud_disk_io(short_rate(total_disk_io as f64).into());
    ui.set_network_interface_count(snapshot.network_interfaces.len() as i32);
    if ui.get_show_network() && ui.get_net_interfaces_open() {
        show_net_interfaces(ui, snapshot);
    }

    ui.set_battery_shown(snapshot.battery.is_some());
    if let Some(battery) = &snapshot.battery {
        let pct = battery_percent(battery.percent);
        ui.set_battery_value(
            pct.map_or_else(|| "–".to_string(), |v| format!("{v:.0}"))
                .into(),
        );
        ui.set_battery_band(battery_band(battery));
        ui.set_battery_detail(battery_detail(battery).into());
        ui.set_battery_share(pct.unwrap_or(0.0) as f32);
        ui.set_battery_charging(battery.state == "charging");
    } else {
        ui.set_battery_charging(false);
    }

    if ui.get_show_processes() {
        let had_gpu_column = ui.get_processes_gpu();
        let had_gpu_list = ui.get_processes_by_gpu().row_count() > 0;
        let has_gpu_column = snapshot.processes.iter().any(|p| p.gpu.is_some())
            || snapshot.processes_by_cpu.iter().any(|p| p.gpu.is_some())
            || snapshot.processes_by_gpu.iter().any(|p| p.gpu.is_some());
        ui.set_processes_gpu(has_gpu_column);
        let (by_cpu, by_gpu, by_memory) = process_rows(snapshot);
        let has_gpu_list = !by_gpu.is_empty();
        let cpu_rebuilt = show_rows(&ui.get_processes_by_cpu(), by_cpu, |rows| {
            ui.set_processes_by_cpu(rows)
        });
        let gpu_rebuilt = show_rows(&ui.get_processes_by_gpu(), by_gpu, |rows| {
            ui.set_processes_by_gpu(rows)
        });
        let mem_rebuilt = show_rows(&ui.get_processes_by_memory(), by_memory, |rows| {
            ui.set_processes_by_memory(rows)
        });
        if had_gpu_column != has_gpu_column
            || had_gpu_list != has_gpu_list
            || cpu_rebuilt
            || gpu_rebuilt
            || mem_rebuilt
        {
            // Rebuilt rows or toggled GPU sort headings may have disappeared
            // under the pointer without sending a hover exit.
            ui.invoke_forget_pointer();
        }
    }
}

/// Shows per-logical-core CPU utilisation in the CPU card drawer. Called only
/// when the drawer is expanded so collapsed 1 s ticks do zero extra work.
pub fn show_cpu_cores(ui: &CompactWindow, snapshot: &Snapshot) {
    let rows = cpu_core_rows(snapshot);
    show_rows(&ui.get_cpu_cores(), rows, |rows| ui.set_cpu_cores(rows));
}

/// Shows the active graphics card headline (for both the compact GPU card and
/// HUD strip) and, when expanded with multiple GPUs, the per-adapter drawer.
pub fn show_gpu(ui: &CompactWindow, snapshot: &Snapshot) {
    let gpus = readable_gpus(snapshot);
    let count = gpus.len();
    ui.set_gpu_shown(count > 0);
    if ui.get_gpu_count() != count as i32 {
        ui.set_gpu_count(count as i32);
    }
    let requested = ui.get_gpu_selected().max(0) as usize;
    let active_idx = clamped_gpu_index(requested, count);
    // Keep the displayed index clamped whenever GPUs are present, without
    // clobbering a persisted selection during an empty startup tick.
    if count > 0 && ui.get_gpu_selected() != active_idx as i32 {
        ui.set_gpu_selected(active_idx as i32);
    }

    let thresholds = &snapshot.usage_thresholds;
    let temp_thresholds = &snapshot.temp_thresholds;
    if let Some(gpu) = gpus.get(active_idx) {
        let memory = Usage::of(gpu.mem.used, gpu.mem.total, gpu.mem.free);
        ui.set_gpu_value(percent(gpu.usage).into());
        ui.set_gpu_share(clamp_share(gpu.usage));
        ui.set_gpu_band(reading_band(thresholds.gpu.band(gpu.usage)));
        ui.set_gpu_name(gpu_model(&gpu.name).into());
        let mut gpu_sub = format!("{} / {} {}", memory.used, memory.total, memory.unit);
        if let Some(w) = gpu.power_watts.filter(|w| w.is_finite() && *w > 0.0) {
            gpu_sub.push_str(&format!(" · {w:.0} W"));
        } else if let Some(rpm) = gpu.fan_rpm.filter(|&r| r > 0) {
            gpu_sub.push_str(&format!(" · {rpm} RPM"));
        }
        ui.set_gpu_detail(gpu_sub.into());
        let vram_label = short_vram(gpu.mem.used, gpu.mem.total);
        ui.set_hud_gpu_vram(vram_label.into());
        let vram_pct = vram_percent(&gpu.mem);
        ui.set_hud_gpu_vram_band(reading_band(thresholds.gpu.band(vram_pct)));
        let temp_unit = ui_to_config_temp_unit(ui.get_temp_unit());
        if gpu.temp > 0.0 && gpu.temp.is_finite() {
            ui.set_gpu_temperature(temp_unit.format_whole(gpu.temp).into());
            ui.set_hud_gpu_temp(temp_unit.format_compact(gpu.temp).into());
            ui.set_gpu_temperature_band(reading_band(temp_thresholds.gpu.band(gpu.temp)));
        } else {
            ui.set_gpu_temperature(SharedString::new());
            ui.set_hud_gpu_temp(SharedString::new());
        }
    } else {
        ui.set_gpu_share(0.0);
        ui.set_hud_gpu_temp(SharedString::new());
        ui.set_hud_gpu_vram(SharedString::new());
        ui.set_hud_gpu_vram_band(ReadingBand::Normal);
    }

    if ui.get_show_gpu() && count > 1 && ui.get_gpu_adapters_open() {
        show_gpu_adapters(ui, snapshot);
    } else if ui.get_gpu_adapters().row_count() > 0 {
        ui.set_gpu_adapters(ModelRc::new(VecModel::default()));
        ui.invoke_forget_pointer();
    }
}

/// Shows every readable graphics adapter inside the GPU card drawer. Called
/// only when expanded with multiple GPUs so single-GPU and collapsed ticks
/// stay free.
pub fn show_gpu_adapters(ui: &CompactWindow, snapshot: &Snapshot) {
    let gpus = readable_gpus(snapshot);
    if gpus.len() <= 1 {
        if ui.get_gpu_adapters().row_count() > 0 {
            ui.set_gpu_adapters(ModelRc::new(VecModel::default()));
            ui.invoke_forget_pointer();
        }
        return;
    }
    let active_idx = clamped_gpu_index(ui.get_gpu_selected().max(0) as usize, gpus.len());
    let temp_unit = ui_to_config_temp_unit(ui.get_temp_unit());
    let rows = gpu_adapter_rows(&gpus, active_idx, snapshot, temp_unit);
    let rebuilt = show_rows(&ui.get_gpu_adapters(), rows, |rows| {
        ui.set_gpu_adapters(rows)
    });
    if rebuilt {
        ui.invoke_forget_pointer();
    }
}

/// Shows the Disk cards, populating expanded I/O and filesystem details only
/// for mountpoints in ``expanded_disks``. When ``collapse_secondary_disks`` is
/// active and multiple drives exist, shows only the primary drive card plus a
/// summary card for the remaining drives (whose inline rows populate only when
/// expanded).
pub fn show_disks(ui: &CompactWindow, snapshot: &Snapshot, expanded_disks: &[String]) {
    if !ui.get_show_disks() {
        return;
    }
    let collapse = ui.get_collapse_secondary_disks();
    let temp_unit = ui_to_config_temp_unit(ui.get_temp_unit());
    let all_rows = disk_rows(snapshot, expanded_disks, temp_unit);
    let shown = shown_disks(snapshot);
    let (primary_rows, secondary_slice): (Vec<DiskRow>, &[&DiskInfo]) =
        if collapse && all_rows.len() > 1 && shown.len() > 1 {
            (all_rows.into_iter().take(1).collect(), &shown[1..])
        } else {
            (all_rows, &[])
        };

    let rebuilt = show_rows(&ui.get_disks(), primary_rows, |rows| ui.set_disks(rows));
    if rebuilt {
        ui.invoke_forget_pointer();
    }

    let sec_count = secondary_slice.len() as i32;
    if ui.get_secondary_disks_count() != sec_count {
        ui.set_secondary_disks_count(sec_count);
    }
    if secondary_slice.is_empty() {
        if ui.get_secondary_disks().row_count() > 0 {
            ui.set_secondary_disks(ModelRc::new(VecModel::default()));
            ui.invoke_forget_pointer();
        }
        return;
    }

    let summary = secondary_disks_summary(secondary_slice, snapshot);
    if ui.get_secondary_disks_value().as_str() != summary.value {
        ui.set_secondary_disks_value(summary.value.into());
    }
    if (ui.get_secondary_disks_share() - summary.share).abs() > f32::EPSILON {
        ui.set_secondary_disks_share(summary.share);
    }
    if ui.get_secondary_disks_band() != summary.band {
        ui.set_secondary_disks_band(summary.band);
    }
    if ui.get_secondary_disks_detail().as_str() != summary.detail {
        ui.set_secondary_disks_detail(summary.detail.into());
    }

    if ui.get_secondary_disks_open() {
        show_secondary_disks(ui, snapshot);
    } else if ui.get_secondary_disks().row_count() > 0 {
        ui.set_secondary_disks(ModelRc::new(VecModel::default()));
        ui.invoke_forget_pointer();
    }
}

/// Populates the inline secondary-drives drawer when collapsed secondary drives
/// are expanded. Called only while expanded so collapsed 1 s ticks stay free.
pub fn show_secondary_disks(ui: &CompactWindow, snapshot: &Snapshot) {
    let shown = shown_disks(snapshot);
    if shown.len() <= 1 || !ui.get_collapse_secondary_disks() {
        if ui.get_secondary_disks().row_count() > 0 {
            ui.set_secondary_disks(ModelRc::new(VecModel::default()));
            ui.invoke_forget_pointer();
        }
        return;
    }
    let temp_unit = ui_to_config_temp_unit(ui.get_temp_unit());
    let rows = secondary_disk_rows(&shown[1..], snapshot, temp_unit);
    let rebuilt = show_rows(&ui.get_secondary_disks(), rows, |rows| {
        ui.set_secondary_disks(rows)
    });
    if rebuilt {
        ui.invoke_forget_pointer();
    }
}

struct SecondaryDisksSummary {
    value: String,
    share: f32,
    band: ReadingBand,
    detail: String,
}

fn secondary_disks_summary(drives: &[&DiskInfo], snapshot: &Snapshot) -> SecondaryDisksSummary {
    let mut total_gib = 0.0_f64;
    let mut used_gib = 0.0_f64;
    let mut max_pct = 0.0_f64;
    let mut total_io = 0_u64;
    let mut any_io = false;
    for disk in drives {
        if disk.total.is_finite() && disk.total > 0.0 {
            total_gib += disk.total;
        }
        if disk.used.is_finite() && disk.used >= 0.0 {
            used_gib += disk.used;
        }
        if disk.percent.is_finite() {
            max_pct = max_pct.max(disk.percent.clamp(0.0, 100.0));
        }
        if let Some(io) = &disk.io {
            any_io = true;
            total_io = total_io
                .saturating_add(io.read_bytes_per_sec.saturating_add(io.write_bytes_per_sec));
        }
    }
    let free_gib = (total_gib - used_gib).max(0.0);
    let usage = Usage::of(used_gib, total_gib, free_gib);
    let mut detail = format!("{} / {} {}", usage.used, usage.total, usage.unit);
    if any_io {
        detail.push_str(" · ");
        detail.push_str(&rate(total_io as f64));
    }
    SecondaryDisksSummary {
        value: percent(max_pct),
        share: clamp_share(max_pct),
        band: reading_band(snapshot.usage_thresholds.disk.band(max_pct)),
        detail,
    }
}

fn secondary_disk_rows(
    drives: &[&DiskInfo],
    snapshot: &Snapshot,
    temp_unit: ConfigTempUnit,
) -> Vec<SecondaryDiskRow> {
    drives
        .iter()
        .map(|disk| {
            let usage = Usage::of(disk.used, disk.total, disk.free);
            let mut detail = format!("{} / {} {}", usage.used, usage.total, usage.unit);
            if let Some(io) = &disk.io {
                let io_rate = io.read_bytes_per_sec.saturating_add(io.write_bytes_per_sec) as f64;
                detail.push_str(" · ");
                detail.push_str(&rate(io_rate));
            }
            let (temp, temp_band) = match disk.temp.filter(|t| t.is_finite() && *t > 0.0) {
                Some(c) => (
                    temp_unit.format_whole(c),
                    reading_band(snapshot.temp_thresholds.disk.band(c)),
                ),
                None => (String::new(), ReadingBand::Normal),
            };
            SecondaryDiskRow {
                name: disk_name(disk).into(),
                value: format!("{}%", percent(disk.percent)).into(),
                share: clamp_share(disk.percent),
                band: reading_band(snapshot.usage_thresholds.disk.band(disk.percent)),
                detail: detail.into(),
                temp: temp.into(),
                temp_band,
            }
        })
        .collect()
}

fn gpu_adapter_rows(
    gpus: &[&Gpu],
    selected: usize,
    snapshot: &Snapshot,
    temp_unit: ConfigTempUnit,
) -> Vec<GpuAdapterRow> {
    let usage_t = &snapshot.usage_thresholds.gpu;
    let temp_t = &snapshot.temp_thresholds.gpu;
    gpus.iter()
        .enumerate()
        .map(|(idx, gpu)| {
            let vram = if gpu.mem.total.is_finite() && gpu.mem.total > 0.0 {
                let mem = Usage::of(gpu.mem.used, gpu.mem.total, gpu.mem.free);
                format!("{} / {} {}", mem.used, mem.total, mem.unit)
            } else {
                String::new()
            };
            let (temp, temp_band) = if gpu.temp > 0.0 && gpu.temp.is_finite() {
                (
                    temp_unit.format_whole(gpu.temp),
                    reading_band(temp_t.band(gpu.temp)),
                )
            } else {
                (String::new(), ReadingBand::Normal)
            };
            GpuAdapterRow {
                index: idx as i32,
                badge: format!("#{idx}").into(),
                name: or_dash(gpu_model(&gpu.name)).into(),
                value: format!("{}%", percent(gpu.usage)).into(),
                share: clamp_share(gpu.usage),
                band: reading_band(usage_t.band(gpu.usage)),
                vram: vram.into(),
                temp: temp.into(),
                temp_band,
                extra: gpu_power_and_fan(gpu.power_watts, gpu.fan_rpm).into(),
                selected: idx == selected,
            }
        })
        .collect()
}

/// Formats both GPU power draw and fan speed when reported (e.g.
/// ``"145 W · 1420 RPM"``), omitting unavailable sensors cleanly.
fn gpu_power_and_fan(power_watts: Option<f64>, fan_rpm: Option<u32>) -> String {
    let mut parts = Vec::with_capacity(2);
    if let Some(w) = power_watts.filter(|w| w.is_finite() && *w > 0.0) {
        parts.push(format!("{w:.0} W"));
    }
    if let Some(rpm) = fan_rpm.filter(|&r| r > 0) {
        parts.push(format!("{rpm} RPM"));
    }
    parts.join(" · ")
}

/// Shows per-adapter network rates, link speeds, and non-zero drop/error badges
/// in the Network card drawer. Called only when expanded.
pub fn show_net_interfaces(ui: &CompactWindow, snapshot: &Snapshot) {
    let rows = net_interface_rows(snapshot);
    show_rows(&ui.get_net_interfaces(), rows, |rows| {
        ui.set_net_interfaces(rows)
    });
}

fn cpu_core_rows(snapshot: &Snapshot) -> Vec<CpuCoreRow> {
    let thresholds = &snapshot.usage_thresholds.cpu;
    snapshot
        .cpu
        .per_core
        .iter()
        .enumerate()
        .map(|(idx, &raw)| {
            let pct = if raw.is_finite() {
                f64::from(raw).clamp(0.0, 100.0)
            } else {
                0.0
            };
            CpuCoreRow {
                label: format!("C{idx}").into(),
                value: format!("{pct:.0}%").into(),
                share: pct as f32,
                band: reading_band(thresholds.band(pct)),
            }
        })
        .collect()
}

fn net_interface_rows(snapshot: &Snapshot) -> Vec<NetInterfaceRow> {
    snapshot
        .network_interfaces
        .iter()
        .map(|iface| NetInterfaceRow {
            name: iface.name.as_str().into(),
            speed: format_link_speed(iface.speed_mbps).into(),
            down: format!("↓ {}", rate(iface.rx_bytes_per_sec as f64)).into(),
            up: format!("↑ {}", rate(iface.tx_bytes_per_sec as f64)).into(),
            issue: format_net_issue(
                iface.dropin.saturating_add(iface.dropout),
                iface.error_in.saturating_add(iface.error_out),
            )
            .into(),
        })
        .collect()
}

/// Formats negotiated link speed (``1000`` -> ``"1 Gbps"``, ``2500`` ->
/// ``"2.5 Gbps"``, ``100`` -> ``"100 Mbps"``), returning empty when unknown.
fn format_link_speed(mbps: Option<u64>) -> String {
    match mbps {
        Some(m) if m >= 1000 => {
            if m.is_multiple_of(1000) {
                format!("{} Gbps", m / 1000)
            } else {
                format!("{:.1} Gbps", m as f64 / 1000.0)
            }
        }
        Some(m) if m > 0 => format!("{m} Mbps"),
        _ => String::new(),
    }
}

/// Formats non-zero packet drop / error counts for compact display.
fn format_net_issue(drops: u64, errors: u64) -> String {
    match (drops > 0, errors > 0) {
        (false, false) => String::new(),
        (true, false) => format!("{drops} drop"),
        (false, true) => format!("{errors} err"),
        (true, true) => format!("{drops} drop · {errors} err"),
    }
}

/// ``rows`` as a list for the layout, unless they are what ``shown``
/// already holds. Handing the layout a new list has it build every row
/// again, and service checks and alert incident lists change infrequently,
/// so most of the time there is nothing new to build.
fn changed<T: Clone + PartialEq + 'static>(shown: &ModelRc<T>, rows: Vec<T>) -> Option<ModelRc<T>> {
    if shown.row_count() == rows.len() && shown.iter().eq(rows.iter().cloned()) {
        return None;
    }
    Some(ModelRc::new(VecModel::from(rows)))
}

/// Shows ``rows`` in the list the layout holds as ``shown``. While there
/// are as many rows as before, each one that reads differently is changed
/// where it is, which leaves the layout's cards and rows standing; only a
/// different number of rows has ``replace`` hand it a new list. Returns
/// ``true`` when ``replace`` ran so callers know row subtrees were rebuilt.
fn show_rows<T: Clone + PartialEq + 'static>(
    shown: &ModelRc<T>,
    rows: Vec<T>,
    replace: impl FnOnce(ModelRc<T>),
) -> bool {
    if shown.row_count() != rows.len() {
        replace(ModelRc::new(VecModel::from(rows)));
        return true;
    }
    for (index, row) in rows.into_iter().enumerate() {
        if shown.row_data(index).as_ref() != Some(&row) {
            shown.set_row_data(index, row);
        }
    }
    false
}

/// How many Disk cards ``snapshot`` fills.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn disk_cards(snapshot: &Snapshot) -> usize {
    shown_disks(snapshot).len().max(1)
}

/// The disks that get a card each, in the order of the cards: the
/// collector's list (the primary disk first) without what isn't a disk
/// to its owner. That is anything of no size (a card reader with no card
/// in it), Linux's loop devices (snap packages), and a device already
/// listed under another mount point.
fn shown_disks(snapshot: &Snapshot) -> Vec<&DiskInfo> {
    let mut shown: Vec<&DiskInfo> = Vec::new();
    for disk in &snapshot.disks {
        let sized = disk.total.is_finite() && disk.total > 0.0;
        let listed = shown.iter().any(|other| other.device == disk.device);
        if sized && !listed && !disk.device.starts_with("/dev/loop") {
            shown.push(disk);
        }
    }
    shown
}

/// What ``disk`` is reading and writing, in bytes a second, where that
/// is known. A machine's only disk does all of the machine's reading
/// and writing, so there the total stands in for a figure of its own.
fn disk_throughput(disk: &DiskInfo, shown: &[&DiskInfo], snapshot: &Snapshot) -> Option<f64> {
    let both =
        |io: &crate::snapshot::DiskIo| (io.read_bytes_per_sec + io.write_bytes_per_sec) as f64;
    match &disk.io {
        Some(io) => Some(both(io)),
        None if shown.len() == 1 => Some(both(&snapshot.disk_io)),
        None => None,
    }
}

/// Which disk a card is for: where it is mounted, and what its owner
/// called it if anything. "C: · Games", or "/home".
fn disk_name(disk: &DiskInfo) -> String {
    let mountpoint = match disk.mountpoint.trim_end_matches('\\') {
        "" => disk.mountpoint.as_str(),
        trimmed => trimmed,
    };
    if disk.label.is_empty() {
        mountpoint.to_string()
    } else {
        format!("{mountpoint} · {}", disk.label)
    }
}

/// Formats an IOPS counter concisely (exact integers below 10k, ``12.4k``
/// above) so expanded Disk I/O drawers stay crisp at 360 px.
fn format_iops(iops: u64) -> String {
    if iops >= 10_000 {
        format!("{:.1}k", iops as f64 / 1_000.0)
    } else {
        iops.to_string()
    }
}

/// Formats mean I/O completion latency (``"<0.1 ms"``, ``"1.4 ms"``,
/// ``"120 ms"``), returning empty when missing or non-positive.
fn format_await_ms(ms: Option<f64>) -> String {
    let Some(ms) = ms.filter(|v| v.is_finite() && *v > 0.0) else {
        return String::new();
    };
    if ms < 0.05 {
        "<0.1 ms".into()
    } else if ms < 100.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

/// The Disk cards: one for each shown disk, or one for the primary disk
/// alone from a collector that lists none. Expanded I/O and filesystem fields
/// are formatted only for keys present in ``expanded_disks``.
fn disk_rows(
    snapshot: &Snapshot,
    expanded_disks: &[String],
    temp_unit: ConfigTempUnit,
) -> Vec<DiskRow> {
    struct DiskRowInput<'a> {
        key: &'a str,
        name: String,
        fstype: &'a str,
        used: f64,
        total: f64,
        free: f64,
        share: f64,
        io: Option<&'a DiskIo>,
        temp: Option<f64>,
        series: Series,
    }
    let row = |input: DiskRowInput<'_>| {
        let usage = Usage::of(input.used, input.total, input.free);
        let throughput = input
            .io
            .map(|io| io.read_bytes_per_sec.saturating_add(io.write_bytes_per_sec) as f64);
        let mut detail = format!("{} / {} {}", usage.used, usage.total, usage.unit);
        if let Some(io_rate) = throughput {
            detail.push_str(" · ");
            detail.push_str(&rate(io_rate));
        }
        if let Some(b) = input
            .io
            .and_then(|io| io.busy_percent)
            .filter(|b| b.is_finite() && *b >= 5.0)
        {
            detail.push_str(&format!(" · {b:.0}% busy"));
        }
        let (temp_text, temp_band) = match input.temp.filter(|t| t.is_finite() && *t > 0.0) {
            Some(c) => (
                temp_unit.format_whole(c),
                reading_band(snapshot.temp_thresholds.disk.band(c)),
            ),
            None => (String::new(), ReadingBand::Normal),
        };
        let fstype_clean = input.fstype.trim();
        let expandable = input.io.is_some() || !fstype_clean.is_empty();
        let expanded = expandable && expanded_disks.iter().any(|k| k == input.key);
        let (has_io, fstype, read_rate, write_rate, iops, await_ms, queue_depth) = if expanded {
            let fs = fstype_clean.to_ascii_uppercase();
            if let Some(io) = input.io {
                (
                    true,
                    fs,
                    rate(io.read_bytes_per_sec as f64),
                    rate(io.write_bytes_per_sec as f64),
                    format!(
                        "{} R · {} W",
                        format_iops(io.read_iops),
                        format_iops(io.write_iops)
                    ),
                    format_await_ms(io.avg_await_ms),
                    io.queue_depth.map(|qd| qd.to_string()).unwrap_or_default(),
                )
            } else {
                (
                    false,
                    fs,
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
            }
        } else {
            (
                false,
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            )
        };
        DiskRow {
            key: input.key.into(),
            name: input.name.into(),
            value: percent(input.share).into(),
            detail: detail.into(),
            temp: temp_text.into(),
            temp_band,
            share: clamp_share(input.share),
            band: reading_band(snapshot.usage_thresholds.disk.band(input.share)),
            // Nothing to draw for a disk whose reads and writes aren't known.
            series: if throughput.is_some() {
                input.series.index()
            } else {
                -1
            },
            expandable,
            expanded,
            has_io,
            fstype: fstype.into(),
            read_rate: read_rate.into(),
            write_rate: write_rate.into(),
            iops: iops.into(),
            await_ms: await_ms.into(),
            queue_depth: queue_depth.into(),
        }
    };
    let shown = shown_disks(snapshot);
    if shown.is_empty() {
        let disk = &snapshot.disk;
        return vec![row(DiskRowInput {
            key: PRIMARY_DISK_KEY,
            name: String::new(),
            fstype: "",
            used: disk.used,
            total: disk.total,
            free: disk.free,
            share: disk.percent,
            io: Some(&snapshot.disk_io),
            temp: None,
            series: Series::DiskIo,
        })];
    }
    shown
        .iter()
        .enumerate()
        .map(|(index, disk)| {
            let io = disk.io.as_ref().or(if shown.len() == 1 {
                Some(&snapshot.disk_io)
            } else {
                None
            });
            row(DiskRowInput {
                key: disk.mountpoint.as_str(),
                name: disk_name(disk),
                fstype: disk.fstype.as_str(),
                used: disk.used,
                total: disk.total,
                free: disk.free,
                share: disk.percent,
                io,
                temp: disk.temp,
                series: Series::Disk(index),
            })
        })
        .collect()
}

/// Has the sparklines drawn again, after ``History::remember``.
pub fn redraw_sparklines(ui: &CompactWindow) {
    let charts = ui.global::<Charts>();
    charts.set_revision(charts.get_revision().wrapping_add(1));
}

/// Shows active alerts, mute state, and recent incidents in the compact
/// window's slim alert banner and expandable incident drawer.
pub fn show_alerts(ui: &CompactWindow, response: &EventsResponse) {
    let severity = match response.severity {
        "critical" => 2,
        "warning" => 1,
        _ => 0,
    };
    let active_count = response.active_count.min(i32::MAX as usize) as i32;
    let mute_remaining = response
        .snoozed_until_ms
        .filter(|&until| until > response.now_ms)
        .map(|until| format_mute_remaining(until.saturating_sub(response.now_ms)));
    let muted = mute_remaining.is_some();
    let mute_pill = mute_remaining
        .as_deref()
        .map(|rem| format!("Muted · {rem} left"))
        .unwrap_or_default();
    let summary = alerts_summary(response, mute_remaining.as_deref());

    if ui.get_alerts_severity() != severity {
        ui.set_alerts_severity(severity);
    }
    if ui.get_alerts_active_count() != active_count {
        ui.set_alerts_active_count(active_count);
    }
    if ui.get_alerts_muted() != muted {
        ui.set_alerts_muted(muted);
    }
    if ui.get_alerts_summary().as_str() != summary {
        ui.set_alerts_summary(summary.into());
    }
    if ui.get_alerts_mute_pill().as_str() != mute_pill {
        ui.set_alerts_mute_pill(mute_pill.into());
    }

    // Only build and diff incident rows while the drawer is actually open so
    // collapsed 1 Hz ticks never allocate or touch the row model. IncidentRow
    // has no interactive TouchAreas, so updating rows never resets Pointer.
    let rows = if ui.get_alerts_open() {
        incident_rows(&response.events, response.now_ms)
    } else {
        Vec::new()
    };
    if let Some(rows) = changed(&ui.get_alerts(), rows) {
        ui.set_alerts(rows);
    }
    sync_hud_alert(ui);
}

/// Computes the HUD strip's auto-hiding alert / degraded service indicator
/// level (``0`` hidden, ``1`` warning, ``2`` critical) and concise tooltip.
fn hud_alert_view(
    active_count: i32,
    alerts_severity: i32,
    alerts_summary: &str,
    services_overall: i32,
    services_label: &str,
) -> (i32, String) {
    let alert_sev = if active_count > 0 {
        alerts_severity.clamp(0, 2)
    } else {
        0
    };
    let svc_sev = match services_overall {
        status::OFFLINE => 2,
        status::SLOW => 1,
        _ => 0,
    };
    let level = alert_sev.max(svc_sev);
    if level == 0 {
        return (0, String::new());
    }
    let tip = match (alert_sev > 0, svc_sev > 0) {
        (true, true) => {
            let summary = alerts_summary.trim();
            if summary.is_empty() {
                format!("Services: {services_label}")
            } else {
                format!("{summary} · Services: {services_label}")
            }
        }
        (true, false) => {
            let summary = alerts_summary.trim();
            if summary.is_empty() {
                "Active alert · Click to inspect".into()
            } else if summary.chars().count() <= 36 {
                format!("{summary} · Click to inspect")
            } else {
                summary.to_string()
            }
        }
        (false, true) => format!("Services: {services_label} · Click to inspect"),
        (false, false) => String::new(),
    };
    (level, tip)
}

/// Keeps ``hud_alert_level`` and ``hud_alert_tip`` synchronised with active
/// alerts and degraded/offline service checks, skipping unchanged writes so
/// idle ticks never cause repaints.
fn sync_hud_alert(ui: &CompactWindow) {
    let summary = ui.get_alerts_summary();
    let svc_label = ui.get_services_label();
    let (level, tip) = hud_alert_view(
        ui.get_alerts_active_count(),
        ui.get_alerts_severity(),
        summary.as_str(),
        ui.get_services_overall(),
        svc_label.as_str(),
    );
    if ui.get_hud_alert_level() != level {
        ui.set_hud_alert_level(level);
    }
    if ui.get_hud_alert_tip().as_str() != tip {
        ui.set_hud_alert_tip(tip.into());
    }
}

/// Concise header sentence for the compact alerts banner.
fn alerts_summary(response: &EventsResponse, mute_remaining: Option<&str>) -> String {
    if response.active_count > 0 {
        let count = response.active_count;
        let head = if count == 1 {
            response
                .events
                .iter()
                .find(|e| e.active)
                .map(|e| format!("1 active · {}", incident_subject(e)))
                .unwrap_or_else(|| "1 active alert".into())
        } else {
            format!("{count} active alerts")
        };
        match mute_remaining {
            Some(rem) => format!("{head} · Muted {rem}"),
            None => head,
        }
    } else if let Some(rem) = mute_remaining {
        format!("Alerts muted · {rem} left")
    } else {
        let recent = response.events.len();
        if recent == 0 {
            "All clear".into()
        } else {
            format!("All clear · {recent} recent")
        }
    }
}

/// Short subject label for a single active incident in the collapsed banner.
fn incident_subject(incident: &Incident) -> String {
    let base = match incident.metric.as_str() {
        "cpu" => "CPU usage",
        "cpu_temp" => "CPU temp",
        "gpu" => "GPU usage",
        "gpu_temp" => "GPU temp",
        "memory" => "Memory",
        "swap" => "Swap",
        "disk" => "Disk",
        "disk_temp" => "Drive temp",
        "disk_growth" => "Disk fill",
        "battery" => "Battery",
        "pressure" => "PSI stall",
        "net_errors" => "Network errors",
        "probe" => "Service down",
        "probe_slow" => "Slow service",
        "probe_tls" => "TLS expiry",
        _ => "Alert",
    };
    if incident.target.is_empty() {
        base.into()
    } else {
        format!("{base} ({})", incident.target)
    }
}

/// Orders active incidents first (newest first) followed by newest resolved
/// incidents, capped to ``COMPACT_INCIDENT_LIMIT``.
fn incident_rows(events: &[Incident], now_ms: u64) -> Vec<IncidentRow> {
    let active = events.iter().filter(|e| e.active);
    let resolved = events.iter().filter(|e| !e.active);
    active
        .chain(resolved)
        .take(COMPACT_INCIDENT_LIMIT)
        .map(|inc| {
            let (severity, badge) = if !inc.active {
                (0, "OK")
            } else {
                match inc.severity {
                    AlertSeverity::Critical => (2, "CRIT"),
                    AlertSeverity::Warning => (1, "WARN"),
                }
            };
            IncidentRow {
                severity,
                active: inc.active,
                badge: badge.into(),
                message: inc.message.as_str().into(),
                timing: format!(
                    "{} · {}",
                    format_relative(inc.started_ms, now_ms),
                    format_duration(inc, now_ms)
                )
                .into(),
                onset: format_onset_processes(&inc.top_processes).into(),
            }
        })
        .collect()
}

fn format_mute_remaining(remaining_ms: u64) -> String {
    let mins = remaining_ms.div_ceil(60_000).max(1) as u32;
    format_mins(mins)
}

fn format_relative(started_ms: u64, now_ms: u64) -> String {
    let diff_secs = now_ms.saturating_sub(started_ms) / 1000;
    if diff_secs < 60 {
        format!("{diff_secs}s ago")
    } else if diff_secs < 3600 {
        format!("{}m ago", diff_secs / 60)
    } else if diff_secs < 86_400 {
        let hrs = diff_secs / 3600;
        let mins = (diff_secs % 3600) / 60;
        if mins == 0 {
            format!("{hrs}h ago")
        } else {
            format!("{hrs}h {mins}m ago")
        }
    } else {
        format!("{}d ago", diff_secs / 86_400)
    }
}

fn format_duration(incident: &Incident, now_ms: u64) -> String {
    let end = if incident.active {
        now_ms
    } else {
        incident.resolved_ms.unwrap_or(incident.started_ms)
    };
    let secs = end.saturating_sub(incident.started_ms) / 1000;
    let span = if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let mins = secs / 60;
        let rem_s = secs % 60;
        if rem_s == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem_s}s")
        }
    } else {
        let hrs = secs / 3600;
        let rem_m = (secs % 3600) / 60;
        if rem_m == 0 {
            format!("{hrs}h")
        } else {
            format!("{hrs}h {rem_m}m")
        }
    };
    if incident.active {
        format!("ongoing {span}")
    } else {
        format!("lasted {span}")
    }
}

fn format_onset_processes(procs: &[IncidentProcess]) -> String {
    if procs.is_empty() {
        return String::new();
    }
    let items: Vec<String> = procs
        .iter()
        .take(3)
        .map(|p| {
            let val = if !p.value.is_finite() {
                "0".to_string()
            } else if p.value.fract().abs() < 0.05 {
                format!("{:.0}", p.value)
            } else {
                format!("{:.1}", p.value)
            };
            format!("{} {val}{}", p.name, p.unit)
        })
        .collect();
    format!("At onset: {}", items.join(" · "))
}

/// Shows what the service checks last found. In HUD mode, updates only the
/// overall health verdict and auto-hiding alert dot so 30 s probe latency
/// jitter never rebuilds the hidden compact rows or drops HUD hover state.
pub fn show_services(ui: &CompactWindow, probes: &[ProbeResult]) {
    let rows: Vec<ServiceRow> = probes.iter().map(service_row).collect();
    let (overall, label) = overall(&rows);
    if ui.get_services_overall() != overall {
        ui.set_services_overall(overall);
    }
    if ui.get_services_label().as_str() != label {
        ui.set_services_label(label.into());
    }
    if !ui.get_hud()
        && let Some(rows) = changed(&ui.get_services(), rows)
    {
        ui.set_services(rows);
        // Service links are rebuilt with the model, so any link that was under
        // the pointer may have gone without sending a hover exit.
        ui.invoke_forget_pointer();
    }
    sync_hud_alert(ui);
}

/// How a check stands, as ``ui/compact.slint`` numbers it.
mod status {
    pub const ONLINE: i32 = 1;
    pub const SLOW: i32 = 2;
    pub const OFFLINE: i32 = 3;
}

/// TLS leaf expiry thresholds mirrored from ``alerts.rs`` and ``ServiceStatus.vue``.
const TLS_WARN_DAYS: i64 = 14;
const TLS_CRIT_DAYS: i64 = 3;

/// Formats a compact TLS certificate expiry warning pill (``"TLS 12d"``,
/// ``"TLS 2d"``, or ``"TLS expired"``) and severity level (``0`` hidden,
/// ``1`` warning, ``2`` critical). Healthy certs (> 14 d) stay hidden so
/// narrow 360 px rows stay uncluttered.
fn format_tls_badge(days: Option<i64>) -> (String, i32) {
    match days {
        Some(d) if d < 0 => ("TLS expired".into(), 2),
        Some(d) if d <= TLS_CRIT_DAYS => (format!("TLS {d}d"), 2),
        Some(d) if d <= TLS_WARN_DAYS => (format!("TLS {d}d"), 1),
        _ => (String::new(), 0),
    }
}

/// Formats a compact rolling uptime badge (``"100%"``, ``"99.5%"``, ``"0%"``)
/// and severity level (``0`` >= 99%, ``1`` < 99%, ``2`` < 90%). Rounds to one
/// decimal place before banding so the displayed percentage and colour always
/// agree.
fn format_uptime_badge(uptime_percent: Option<f64>) -> (String, i32) {
    let Some(pct) = uptime_percent
        .filter(|v| v.is_finite())
        .map(|v| (v.clamp(0.0, 100.0) * 10.0).round() / 10.0)
    else {
        return (String::new(), 0);
    };
    let label = if pct >= 100.0 {
        "100%".into()
    } else if pct <= 0.0 {
        "0%".into()
    } else {
        format!("{pct:.1}%")
    };
    let level = if pct < 90.0 {
        2
    } else if pct < 99.0 {
        1
    } else {
        0
    };
    (label, level)
}

fn service_row(probe: &ProbeResult) -> ServiceRow {
    let status = if !probe.ok {
        status::OFFLINE
    } else if probe.latency_ms >= SLOW_MS {
        status::SLOW
    } else {
        status::ONLINE
    };
    let detail = if status == status::OFFLINE {
        probe
            .error
            .clone()
            .filter(|e| !e.is_empty())
            .or_else(|| probe.status_code.map(|code| format!("HTTP {code}")))
            .unwrap_or_else(|| "no response".to_string())
    } else {
        probe.latency_ms.to_string()
    };
    let code = match probe.status_code {
        Some(code) => code.to_string(),
        None if crate::config::parse_tcp_target(&probe.url).is_some() => "TCP".to_string(),
        None => String::new(),
    };
    let (tls_label, tls_level) = format_tls_badge(probe.tls_expiry_days);
    let (uptime, uptime_level) = format_uptime_badge(probe.uptime_percent);
    ServiceRow {
        name: probe.name.as_str().into(),
        url: probe.url.as_str().into(),
        clickable: crate::config::is_web_address(&probe.url),
        status,
        code: code.into(),
        tls_label: tls_label.into(),
        tls_level,
        uptime: uptime.into(),
        uptime_level,
        detail: detail.into(),
    }
}

/// The one-line verdict on all the checks, and how to colour it.
fn overall(rows: &[ServiceRow]) -> (i32, String) {
    if rows.is_empty() {
        return (0, "CHECKING".into());
    }
    let offline = rows.iter().filter(|r| r.status == status::OFFLINE).count();
    let slow = rows.iter().filter(|r| r.status == status::SLOW).count();
    if offline == rows.len() {
        (status::OFFLINE, "ALL DOWN".into())
    } else if offline > 0 {
        (status::OFFLINE, format!("{offline} DOWN"))
    } else if slow > 0 {
        (status::SLOW, "DEGRADED".into())
    } else {
        (status::ONLINE, "ALL OPERATIONAL".into())
    }
}

/// The lists the collector sends, the ten busiest by each measure, as
/// rows: by processor, by graphics card (empty where the collector
/// can't tell that apart by process) and by memory. A process's CPU
/// arrives as a share of one core and is shown as a share of the whole
/// machine, the scale the CPU card uses.
fn process_rows(snapshot: &Snapshot) -> (Vec<ProcessRow>, Vec<ProcessRow>, Vec<ProcessRow>) {
    let cores = f64::from(snapshot.cpu.cores.max(1));
    let finite = |value: f64| value.is_finite().then_some(value);
    struct RowInput<'a> {
        pid: u32,
        name: &'a str,
        username: &'a str,
        count: Option<u32>,
        member_pids: &'a [u32],
        cpu: f64,
        gpu: Option<f64>,
        mem: f64,
        amount: f64,
        most: f64,
    }
    let row = |input: RowInput<'_>| {
        let (mem, mem_unit) = process_memory(input.mem);
        let share = if input.amount.is_finite() && input.most.is_finite() && input.most > 0.0 {
            (input.amount / input.most * 100.0).clamp(2.0, 100.0) as f32
        } else {
            2.0
        };
        let label = match input.count {
            Some(n) if n > 1 => format!("{} ({n})", input.name.to_uppercase()),
            _ => input.name.to_uppercase(),
        };
        ProcessRow {
            name: label.into(),
            raw_name: input.name.into(),
            pid: i32::try_from(input.pid).unwrap_or(0),
            detail: process_detail(input.pid, input.count, input.username).into(),
            instances: process_instances(input.count, input.member_pids).into(),
            share,
            cpu: finite(input.cpu / cores)
                .map(|value| format!("{value:.1}"))
                .unwrap_or_default()
                .into(),
            gpu: input
                .gpu
                .and_then(finite)
                .map(|value| format!("{value:.1}"))
                .unwrap_or_default()
                .into(),
            mem: mem.into(),
            mem_unit: mem_unit.into(),
        }
    };
    let most_cpu = snapshot.processes_by_cpu.iter().fold(1.0_f64, |most, p| {
        most.max(finite(p.cpu / cores).unwrap_or(0.0))
    });
    let by_cpu = snapshot
        .processes_by_cpu
        .iter()
        .map(|p| {
            row(RowInput {
                pid: p.pid,
                name: &p.name,
                username: &p.username,
                count: p.count,
                member_pids: &p.member_pids,
                cpu: p.cpu,
                gpu: p.gpu,
                mem: p.mem,
                amount: p.cpu / cores,
                most: most_cpu,
            })
        })
        .collect();
    // Against a whole percent at least, so a card nobody is using
    // doesn't fill every bar.
    let most_gpu = snapshot.processes_by_gpu.iter().fold(1.0_f64, |most, p| {
        most.max(p.gpu.and_then(finite).unwrap_or(0.0))
    });
    let by_gpu = snapshot
        .processes_by_gpu
        .iter()
        .map(|p| {
            let amount = p.gpu.and_then(finite).unwrap_or(0.0);
            row(RowInput {
                pid: p.pid,
                name: &p.name,
                username: &p.username,
                count: p.count,
                member_pids: &p.member_pids,
                cpu: p.cpu,
                gpu: p.gpu,
                mem: p.mem,
                amount,
                most: most_gpu,
            })
        })
        .collect();
    let most_memory = snapshot
        .processes
        .iter()
        .fold(0.001_f64, |most, p| most.max(finite(p.mem).unwrap_or(0.0)));
    let by_memory = snapshot
        .processes
        .iter()
        .map(|p| {
            row(RowInput {
                pid: p.pid,
                name: &p.name,
                username: &p.username,
                count: p.count,
                member_pids: &p.member_pids,
                cpu: p.cpu,
                gpu: p.gpu,
                mem: p.mem,
                amount: p.mem,
                most: most_memory,
            })
        })
        .collect();
    (by_cpu, by_gpu, by_memory)
}

/// Formats the single-line metadata summary shown when a process row is
/// expanded: ``PID <n> · <user>`` for single processes or
/// ``Lead PID <n> · <k> instances · <user>`` for grouped rows.
fn process_detail(pid: u32, count: Option<u32>, username: &str) -> String {
    let grouped = count.filter(|&n| n > 1);
    let user = username.trim();
    let mut parts = Vec::with_capacity(3);
    if pid > 0 {
        if grouped.is_some() {
            parts.push(format!("Lead PID {pid}"));
        } else {
            parts.push(format!("PID {pid}"));
        }
    }
    if let Some(n) = grouped {
        parts.push(format!("{n} instances"));
    }
    if !user.is_empty() {
        parts.push(user.to_string());
    }
    if parts.is_empty() {
        "PID unavailable".to_string()
    } else {
        parts.join(" · ")
    }
}

/// Formats grouped member PIDs for multi-instance process rows
/// (``PIDs 1024, 2048, … (+N)``), or empty for single-instance rows.
fn process_instances(count: Option<u32>, member_pids: &[u32]) -> String {
    let Some(total) = count.filter(|&n| n > 1) else {
        return String::new();
    };
    let shown: Vec<String> = member_pids
        .iter()
        .copied()
        .filter(|&p| p != 0)
        .take(5)
        .map(|p| p.to_string())
        .collect();
    if shown.len() <= 1 {
        return String::new();
    }
    let extra = (total as usize).saturating_sub(shown.len());
    if extra > 0 {
        format!("PIDs {} (+{extra})", shown.join(", "))
    } else {
        format!("PIDs {}", shown.join(", "))
    }
}

/// A process's memory, which arrives in MiB: whole MiB below a GiB, and
/// two decimals of the larger unit from there.
fn process_memory(mib: f64) -> (String, &'static str) {
    if !mib.is_finite() {
        return ("–".into(), "");
    }
    match size(mib, Unit::MiB) {
        (_, Unit::MiB) => (format!("{mib:.0}"), "MiB"),
        (value, unit) => (format!("{value:.2}"), unit.name()),
    }
}

fn or_dash(text: &str) -> String {
    if text.trim().is_empty() {
        "–".into()
    } else {
        text.to_string()
    }
}

/// Compact rate for the 36 px horizontal HUD strip (e.g. ``1.2M``, ``420K``).
fn short_rate(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec < 0.0 {
        return "0B".into();
    }
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    if bytes_per_sec < KIB {
        format!("{bytes_per_sec:.0}B")
    } else if bytes_per_sec < MIB {
        format!("{:.0}K", bytes_per_sec / KIB)
    } else if bytes_per_sec < GIB {
        format!("{:.1}M", bytes_per_sec / MIB)
    } else {
        format!("{:.1}G", bytes_per_sec / GIB)
    }
}

/// A percent to one decimal, or a dash for a reading that isn't one.
fn percent(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.1}")
    } else {
        "–".into()
    }
}

/// Finite, clamped utilisation share (``0.0..=100.0``) for Slint meters and
/// HUD 2 px micro-bars.
fn clamp_share(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 100.0) as f32
    } else {
        0.0
    }
}

/// Compact GPU VRAM readout for the 36 px HUD strip (e.g. ``2.6/8G``,
/// ``0.8/11.5G``, or ``512/512M`` for sub-GiB cards). Empty when total VRAM
/// is missing or non-finite.
fn short_vram(used_gib: f64, total_gib: f64) -> String {
    if !used_gib.is_finite() || !total_gib.is_finite() || total_gib <= 0.0 {
        return String::new();
    }
    let used = used_gib.max(0.0);
    if total_gib >= 1.0 {
        let total_str = if (total_gib - total_gib.round()).abs() < 0.05 {
            format!("{:.0}", total_gib.round())
        } else {
            format!("{total_gib:.1}")
        };
        format!("{used:.1}/{total_str}G")
    } else {
        format!("{:.0}/{:.0}M", used * 1024.0, total_gib * 1024.0)
    }
}

/// Computes GPU VRAM utilisation percentage safely for threshold banding.
fn vram_percent(mem: &crate::snapshot::GpuMemory) -> f64 {
    if mem.percent.is_finite() {
        mem.percent.clamp(0.0, 100.0)
    } else if mem.used.is_finite() && mem.total.is_finite() && mem.total > 0.0 {
        (mem.used / mem.total * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// "3.60 GHz · 8C/16T" or "3.60 GHz · 16 cores", without the speed where the
/// processor doesn't report one.
fn cpu_detail(mhz: f64, cores: u32, physical_cores: Option<u32>) -> String {
    let core_part = match physical_cores {
        Some(phys) if phys > 0 && phys < cores => format!("{phys}C/{cores}T"),
        _ => format!("{cores} cores"),
    };
    if mhz <= 0.0 || !mhz.is_finite() {
        core_part
    } else if mhz >= 1000.0 {
        format!("{:.2} GHz · {core_part}", mhz / 1000.0)
    } else {
        format!("{mhz:.0} MHz · {core_part}")
    }
}

/// A graphics card's model without its maker, which the card has no room
/// for: "NVIDIA GeForce RTX 3070" as "GeForce RTX 3070".
fn gpu_model(name: &str) -> &str {
    ["NVIDIA ", "AMD ", "Intel "]
        .iter()
        .find_map(|maker| name.strip_prefix(maker))
        .filter(|model| !model.is_empty())
        .unwrap_or(name)
}

/// What memory is fitted, as much as is known: "DDR5-6000 · Corsair" or
/// "DDR4 · Corsair".
fn memory_name(kind: &str, manufacturer: &str, speed_mts: Option<u32>) -> String {
    let kind_part = match speed_mts {
        Some(mts) if mts > 0 && !kind.is_empty() => format!("{kind}-{mts}"),
        _ => kind.to_string(),
    };
    [kind_part.as_str(), manufacturer]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn reading_band(band: UsageBand) -> ReadingBand {
    match band {
        UsageBand::Normal => ReadingBand::Normal,
        UsageBand::Warning => ReadingBand::Warning,
        UsageBand::Critical => ReadingBand::Critical,
    }
}

/// Formats SMBIOS DIMM slot occupancy (``"2/4 slots"``) when both populated
/// and total counts are non-zero.
fn memory_slots(slots_used: Option<u32>, slots_total: Option<u32>) -> String {
    match (slots_used, slots_total) {
        (Some(used), Some(total)) if used > 0 && total > 0 => format!("{used}/{total} slots"),
        _ => String::new(),
    }
}

/// Memory subtitle split into primary RAM usage and an optional threshold-banded
/// swap suffix (``"swap 1.4 GiB (18%)"``) while swap is actively used so the
/// line stays unclipped alongside the sparkline at 420 px.
fn memory_detail_and_swap(
    memory: &Usage,
    swap_total: f64,
    swap_used: f64,
    swap_percent: f64,
) -> (String, String, ReadingBand) {
    if swap_total.is_finite() && swap_total > 0.0 && swap_used.is_finite() && swap_used >= 0.0 {
        let pct = if swap_percent.is_finite() {
            swap_percent.clamp(0.0, 100.0)
        } else {
            (swap_used / swap_total * 100.0).clamp(0.0, 100.0)
        };
        if swap_used >= 0.05 || pct >= 1.0 {
            let (swap_val, swap_unit) = size(swap_used, Unit::GiB);
            let band = if pct >= SWAP_CRIT_PERCENT {
                ReadingBand::Critical
            } else if pct >= SWAP_WARN_PERCENT {
                ReadingBand::Warning
            } else {
                ReadingBand::Normal
            };
            return (
                format!("{} / {} {}", memory.used, memory.total, memory.unit),
                format!("swap {swap_val:.1} {} ({pct:.0}%)", swap_unit.name()),
                band,
            );
        }
    }
    (
        format!(
            "{} / {} {} · {} free",
            memory.used, memory.total, memory.unit, memory.free
        ),
        String::new(),
        ReadingBand::Normal,
    )
}

fn battery_percent(raw: f64) -> Option<f64> {
    raw.is_finite().then(|| raw.clamp(0.0, 100.0))
}

fn battery_band(battery: &crate::snapshot::Battery) -> ReadingBand {
    let Some(pct) = battery_percent(battery.percent) else {
        return ReadingBand::Normal;
    };
    if battery.ac_plugged {
        ReadingBand::Normal
    } else if pct <= 10.0 {
        ReadingBand::Critical
    } else if pct <= 20.0 {
        ReadingBand::Warning
    } else {
        ReadingBand::Normal
    }
}

fn format_mins(mins: u32) -> String {
    let h = mins / 60;
    let m = mins % 60;
    if h == 0 {
        format!("{m}m")
    } else if m == 0 {
        format!("{h}h")
    } else {
        format!("{h}h {m}m")
    }
}

fn battery_detail(battery: &crate::snapshot::Battery) -> String {
    let label = match battery.state.as_str() {
        "charging" => "Charging",
        "discharging" => "On battery",
        "full" => "Full · AC",
        "plugged" => "Plugged in",
        _ if battery.ac_plugged => "AC power",
        _ => "Battery",
    };
    match battery.time_remaining_mins {
        Some(mins) if mins > 0 => format!("{label} · {}", format_mins(mins)),
        _ => label.to_string(),
    }
}

/// "1 day, 6 hrs, 6 mins, 4 secs" as "1d 6h 6m 4s".
fn short_uptime(uptime: &str) -> String {
    uptime
        .split(',')
        .filter_map(|part| {
            let mut words = part.split_whitespace();
            let count = words.next()?;
            let unit = words.next()?.chars().next()?;
            Some(format!("{count}{unit}"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    MiB,
    GiB,
    TiB,
}

impl Unit {
    const ALL: [Unit; 3] = [Unit::MiB, Unit::GiB, Unit::TiB];

    fn name(self) -> &'static str {
        match self {
            Unit::MiB => "MiB",
            Unit::GiB => "GiB",
            Unit::TiB => "TiB",
        }
    }

    /// How many MiB one of it is.
    fn in_mib(self) -> f64 {
        1024_f64.powi(self as i32)
    }
}

/// ``amount`` of ``from`` in the largest of MiB, GiB and TiB that keeps
/// the number at 1 or more, so a 1863 GiB drive reads as 1.82 TiB.
fn size(amount: f64, from: Unit) -> (f64, Unit) {
    let mib = amount * from.in_mib();
    let unit = Unit::ALL
        .into_iter()
        .rev()
        .find(|unit| mib.abs() >= unit.in_mib())
        .unwrap_or(Unit::MiB);
    (mib / unit.in_mib(), unit)
}

/// Used, total and free in one unit, the total's: "12.4 / 31.8 GiB".
struct Usage {
    used: String,
    total: String,
    free: String,
    unit: &'static str,
}

impl Usage {
    /// All three arrive in GiB.
    fn of(used: f64, total: f64, free: f64) -> Usage {
        let (total, unit) = if total.is_finite() {
            size(total, Unit::GiB)
        } else {
            (f64::NAN, Unit::GiB)
        };
        let in_unit = |gib: f64| {
            if gib.is_finite() {
                format!("{:.1}", gib * Unit::GiB.in_mib() / unit.in_mib())
            } else {
                "–".to_string()
            }
        };
        Usage {
            used: in_unit(used),
            free: in_unit(free),
            total: if total.is_finite() {
                format!("{total:.1}")
            } else {
                "--".into()
            },
            unit: unit.name(),
        }
    }
}

/// A throughput in bytes a second, in the largest unit that keeps the
/// number at 1 or more.
fn rate(bytes_per_second: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let n = if bytes_per_second.is_finite() {
        bytes_per_second.max(0.0)
    } else {
        0.0
    };
    if n >= GB {
        format!("{:.2} GB/s", n / GB)
    } else if n >= MB {
        format!("{:.2} MB/s", n / MB)
    } else if n >= KB {
        format!("{:.1} KB/s", n / KB)
    } else {
        format!("{n:.0} B/s")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConfigTempUnit, History, Series, Unit, Usage, cpu_detail, disk_cards, disk_rows, gpu_model,
        memory_name, overall, percent, process_memory, process_rows, rate, service_row,
        short_uptime, size, status,
    };
    use crate::server::probes::ProbeResult;
    use crate::snapshot::{DiskInfo, DiskIo, Gpu, Process, ProcessCpu, Snapshot};

    #[test]
    fn uptime_is_shortened_to_initials() {
        assert_eq!(short_uptime("1 day, 6 hrs, 6 mins, 4 secs"), "1d 6h 6m 4s");
        assert_eq!(short_uptime("23 mins, 24 secs"), "23m 24s");
        assert_eq!(short_uptime("1 hr"), "1h");
        assert_eq!(short_uptime(""), "");
    }

    #[test]
    fn sizes_use_the_largest_unit_that_fits() {
        assert_eq!(size(15.7, Unit::GiB), (15.7, Unit::GiB));
        assert_eq!(size(0.5, Unit::GiB), (512.0, Unit::MiB));
        let (value, unit) = size(1863.0, Unit::GiB);
        assert_eq!(unit, Unit::TiB);
        assert_eq!(format!("{value:.2}"), "1.82");
        assert_eq!(size(455.0, Unit::MiB), (455.0, Unit::MiB));
    }

    #[test]
    fn usage_is_all_in_the_totals_unit() {
        let usage = Usage::of(0.7, 15.7, 15.0);
        assert_eq!(
            (
                usage.used.as_str(),
                usage.total.as_str(),
                usage.free.as_str(),
                usage.unit
            ),
            ("0.7", "15.7", "15.0", "GiB")
        );
        // A two-terabyte drive: used and free follow it into TiB.
        let usage = Usage::of(931.5, 1863.0, 931.5);
        assert_eq!(
            (usage.used.as_str(), usage.total.as_str(), usage.unit),
            ("0.9", "1.8", "TiB")
        );
    }

    #[test]
    fn rates_step_up_through_the_units() {
        assert_eq!(rate(0.0), "0 B/s");
        assert_eq!(rate(1023.0), "1023 B/s");
        assert_eq!(rate(250_000.0), "244.1 KB/s");
        assert_eq!(rate(5.0 * 1024.0 * 1024.0), "5.00 MB/s");
        assert_eq!(rate(f64::NAN), "0 B/s");
        assert_eq!(rate(-4.0), "0 B/s");
    }

    #[test]
    fn readings_that_are_not_numbers_show_a_dash() {
        assert_eq!(percent(1.84), "1.8");
        assert_eq!(percent(f64::NAN), "–");
    }

    #[test]
    fn cpu_detail_leaves_out_an_unknown_speed() {
        assert_eq!(cpu_detail(2100.0, 4, None), "2.10 GHz · 4 cores");
        assert_eq!(cpu_detail(3600.0, 16, Some(8)), "3.60 GHz · 8C/16T");
        assert_eq!(cpu_detail(800.0, 2, Some(2)), "800 MHz · 2 cores");
        assert_eq!(cpu_detail(0.0, 16, None), "16 cores");
    }

    #[test]
    fn process_memory_is_whole_mib_below_a_gib() {
        assert_eq!(process_memory(455.4), ("455".into(), "MiB"));
        assert_eq!(process_memory(2048.0), ("2.00".into(), "GiB"));
    }

    fn snapshot() -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.cpu.cores = 4;
        snapshot.processes_by_cpu = vec![
            ProcessCpu {
                pid: 1,
                name: "chrome".into(),
                username: "chris".into(),
                cpu: 200.0,
                mem: 455.0,
                gpu: Some(41.26),
                count: None,
                member_pids: vec![1],
            },
            ProcessCpu {
                pid: 2,
                name: "idle".into(),
                username: "chris".into(),
                cpu: 0.0,
                mem: 7.0,
                gpu: None,
                count: None,
                member_pids: vec![2],
            },
        ];
        snapshot.processes = vec![Process {
            pid: 1,
            name: "chrome".into(),
            username: "chris".into(),
            mem: 455.0,
            cpu: 200.0,
            gpu: Some(41.26),
            count: None,
            member_pids: vec![1],
        }];
        snapshot
    }

    /// The same machine with a list by graphics card too.
    fn snapshot_with_a_list_by_gpu() -> Snapshot {
        let mut snapshot = snapshot();
        let process = |name: &str, cpu: f64, gpu: f64| Process {
            pid: 1,
            name: name.into(),
            username: "chris".into(),
            mem: 455.0,
            cpu,
            gpu: Some(gpu),
            count: None,
            member_pids: vec![1],
        };
        snapshot.processes_by_gpu = vec![
            process("game", 40.0, 82.5),
            process("chrome", 200.0, 41.26),
            process("idle", 0.0, 0.0),
        ];
        snapshot
    }

    #[test]
    fn process_cpu_is_a_share_of_the_whole_machine() {
        let (by_cpu, by_gpu, by_memory) = process_rows(&snapshot());
        // No list by graphics card from a collector that can't tell.
        assert!(by_gpu.is_empty());
        // Two of four cores flat out is half the machine.
        assert_eq!(by_cpu[0].cpu, "50.0");
        assert_eq!(by_cpu[0].name, "CHROME");
        assert_eq!(by_cpu[0].share, 100.0);
        // An idle process still gets a sliver of bar.
        assert_eq!(by_cpu[1].share, 2.0);
        assert_eq!(by_memory[0].mem, "455");
        assert_eq!(by_memory[0].share, 100.0);
        // Its share of the graphics card, and blank where that isn't known.
        assert_eq!(by_cpu[0].gpu, "41.3");
        assert_eq!(by_cpu[1].gpu, "");
        assert_eq!(by_memory[0].gpu, "41.3");
    }

    #[test]
    fn the_list_by_gpu_is_drawn_against_its_busiest() {
        let (_, by_gpu, _) = process_rows(&snapshot_with_a_list_by_gpu());
        let shown: Vec<_> = by_gpu
            .iter()
            .map(|row| (row.name.as_str(), row.gpu.as_str(), row.share))
            .collect();
        assert_eq!(
            shown,
            [
                ("GAME", "82.5", 100.0),
                ("CHROME", "41.3", (41.26_f64 / 82.5 * 100.0) as f32),
                ("IDLE", "0.0", 2.0),
            ]
        );
    }

    #[test]
    fn an_idle_card_fills_no_bars() {
        let mut snapshot = snapshot_with_a_list_by_gpu();
        for process in &mut snapshot.processes_by_gpu {
            process.gpu = Some(0.2);
        }
        let (_, by_gpu, _) = process_rows(&snapshot);
        assert!(by_gpu.iter().all(|row| row.share == 20.0));
    }

    #[test]
    fn part_names_are_cut_to_what_matters() {
        assert_eq!(gpu_model("NVIDIA GeForce RTX 3070"), "GeForce RTX 3070");
        assert_eq!(gpu_model("AMD Radeon RX 6800 XT"), "Radeon RX 6800 XT");
        assert_eq!(gpu_model("Intel UHD Graphics 750"), "UHD Graphics 750");
        assert_eq!(gpu_model("Graphics card"), "Graphics card");
        assert_eq!(memory_name("DDR4", "Corsair", None), "DDR4 · Corsair");
        assert_eq!(
            memory_name("DDR5", "G.Skill", Some(6000)),
            "DDR5-6000 · G.Skill"
        );
        assert_eq!(memory_name("DDR5", "", None), "DDR5");
        assert_eq!(memory_name("", "", None), "");
    }

    #[test]
    fn the_graphics_card_has_a_line_of_its_own() {
        let mut history = History::default();
        let mut snapshot = Snapshot::default();
        history.remember(&snapshot);
        snapshot.gpu = Some(Gpu {
            usage: 80.0,
            ..Gpu::default()
        });
        history.remember(&snapshot);
        assert_eq!(history.of(Series::Gpu), [0.0, 80.0]);
        assert_eq!(history.top(Series::Gpu), 80.0 * 1.15);
    }

    /// A disk half full, reading and writing ``bytes`` a second between
    /// them, or not saying if ``None``.
    fn disk(mountpoint: &str, label: &str, total: f64, bytes: Option<u64>) -> DiskInfo {
        DiskInfo {
            device: mountpoint.into(),
            mountpoint: mountpoint.into(),
            label: label.into(),
            fstype: "NTFS".into(),
            total,
            used: total / 2.0,
            free: total / 2.0,
            percent: 50.0,
            io: bytes.map(|bytes| DiskIo {
                read_bytes_per_sec: bytes / 4,
                write_bytes_per_sec: bytes - bytes / 4,
                ..DiskIo::default()
            }),
            temp: None,
        }
    }

    /// What the cards say: each one's name, detail and series.
    fn said(snapshot: &Snapshot) -> Vec<(String, String, i32)> {
        disk_rows(snapshot, &[], ConfigTempUnit::Celsius)
            .iter()
            .map(|row| (row.name.to_string(), row.detail.to_string(), row.series))
            .collect()
    }

    #[test]
    fn every_disk_has_a_card_with_its_own_reads_and_writes() {
        let mut snapshot = Snapshot::default();
        snapshot.disk_io.read_bytes_per_sec = 9 * 1024 * 1024;
        snapshot.disks = vec![
            disk("C:\\", "", 475.1, Some(2 * 1024 * 1024)),
            disk("D:\\", "Games", 1863.0, Some(0)),
            disk("E:\\", "Backup", 931.5, None),
        ];
        assert_eq!(
            said(&snapshot),
            [
                ("C:".into(), "237.6 / 475.1 GiB · 2.00 MB/s".into(), 100),
                ("D: · Games".into(), "0.9 / 1.8 TiB · 0 B/s".into(), 101),
                // No figure and no sparkline where the disk doesn't say.
                ("E: · Backup".into(), "465.8 / 931.5 GiB".into(), -1),
            ]
        );
        assert_eq!(
            disk_rows(&snapshot, &[], ConfigTempUnit::Celsius)[1].value,
            "50.0"
        );
        assert_eq!(
            disk_rows(&snapshot, &[], ConfigTempUnit::Celsius)[1].share,
            50.0
        );
        assert_eq!(disk_cards(&snapshot), 3);
    }

    #[test]
    fn only_real_disks_get_a_card() {
        let mut snapshot = Snapshot::default();
        let on = |device: &str, mountpoint: &str, total: f64| DiskInfo {
            device: device.into(),
            ..disk(mountpoint, "", total, Some(0))
        };
        snapshot.disks = vec![
            on("/dev/nvme0n1p2", "/", 475.1),
            // The same partition again, a snap package and an empty slot.
            on("/dev/nvme0n1p2", "/var/lib/docker", 475.1),
            on("/dev/loop3", "/snap/core22/1122", 0.07),
            on("/dev/sdb1", "/media/card", 0.0),
            on("/dev/sda1", "/home", 1863.0),
        ];
        let names: Vec<_> = said(&snapshot).into_iter().map(|row| row.0).collect();
        assert_eq!(names, ["/", "/home"]);
    }

    #[test]
    fn a_machine_that_lists_no_disks_shows_its_primary_one() {
        let mut snapshot = Snapshot::default();
        snapshot.disk.total = 475.1;
        snapshot.disk.used = 400.1;
        snapshot.disk.free = 75.0;
        snapshot.disk.percent = 84.2;
        snapshot.disk_io.write_bytes_per_sec = 1_331_692;
        assert_eq!(
            said(&snapshot),
            [(
                String::new(),
                "400.1 / 475.1 GiB · 1.27 MB/s".into(),
                Series::DiskIo.index()
            )]
        );
        assert_eq!(
            disk_rows(&snapshot, &[], ConfigTempUnit::Celsius)[0].value,
            "84.2"
        );
        assert_eq!(disk_cards(&snapshot), 1);
    }

    #[test]
    fn an_only_disk_that_does_not_say_takes_the_machines_total() {
        let mut snapshot = Snapshot::default();
        snapshot.disk_io.read_bytes_per_sec = 5 * 1024 * 1024;
        snapshot.disks = vec![disk("/", "", 100.0, None)];
        assert_eq!(
            said(&snapshot),
            [("/".into(), "50.0 / 100.0 GiB · 5.00 MB/s".into(), 100)]
        );
        let mut history = History::default();
        history.remember(&snapshot);
        assert_eq!(history.of(Series::Disk(0)), [5.0 * 1024.0 * 1024.0]);
    }

    #[test]
    fn a_disks_line_follows_the_disk() {
        let mut history = History::default();
        let mut snapshot = Snapshot {
            disks: vec![
                disk("C:\\", "", 475.1, Some(100)),
                disk("D:\\", "", 931.5, Some(200)),
                disk("E:\\", "", 931.5, Some(300)),
            ],
            ..Snapshot::default()
        };
        history.remember(&snapshot);
        history.remember(&snapshot);
        assert_eq!(history.of(Series::Disk(1)), [200.0, 200.0]);
        assert_eq!(history.of(Series::Disk(2)), [300.0, 300.0]);
        // D: is unplugged: E: moves up a card and keeps its line.
        snapshot.disks.remove(1);
        history.remember(&snapshot);
        assert_eq!(history.of(Series::Disk(1)), [300.0, 300.0, 300.0]);
        assert!(history.of(Series::Disk(2)).is_empty());
        // Back again, it starts a new one.
        snapshot.disks.insert(1, disk("D:\\", "", 931.5, Some(200)));
        history.remember(&snapshot);
        assert_eq!(history.of(Series::Disk(1)), [200.0]);
        // Each is drawn against its own busiest second, a megabyte at least.
        assert_eq!(history.top(Series::Disk(1)), 1024.0 * 1024.0);
        assert_eq!(
            Series::from_index(Series::Disk(2).index()),
            Some(Series::Disk(2))
        );
        assert_eq!(Series::from_index(5), Some(Series::Gpu));
        assert_eq!(Series::from_index(6), Some(Series::CpuTemp));
        assert_eq!(Series::from_index(7), Some(Series::GpuTemp));
        assert_eq!(Series::from_index(8), None);
    }

    fn probe(ok: bool, latency_ms: u64) -> ProbeResult {
        ProbeResult {
            name: "site".into(),
            url: "https://example.com".into(),
            ok,
            status_code: ok.then_some(200),
            expected_status: None,
            latency_ms,
            error: None,
            tls_expiry_days: None,
            uptime_percent: None,
            history_ms: Vec::new(),
        }
    }

    #[test]
    fn services_are_online_slow_or_offline() {
        use super::{format_tls_badge, format_uptime_badge};

        assert_eq!(service_row(&probe(true, 12)).status, status::ONLINE);
        assert_eq!(service_row(&probe(true, 12)).detail, "12");
        assert_eq!(service_row(&probe(true, 800)).status, status::SLOW);
        let down = service_row(&probe(false, 3000));
        assert_eq!(down.status, status::OFFLINE);
        assert_eq!(down.detail, "no response");
        assert_eq!(down.code, "");

        let mut http_fail = probe(false, 80);
        http_fail.status_code = Some(502);
        let http_fail_row = service_row(&http_fail);
        assert_eq!(http_fail_row.status, status::OFFLINE);
        assert_eq!(http_fail_row.code, "502");
        assert_eq!(http_fail_row.detail, "HTTP 502");

        let mut mismatch = probe(false, 45);
        mismatch.status_code = Some(302);
        mismatch.expected_status = Some("200".into());
        mismatch.error = Some("expected 200".into());
        let mismatch_row = service_row(&mismatch);
        assert_eq!(mismatch_row.status, status::OFFLINE);
        assert_eq!(mismatch_row.code, "302");
        assert_eq!(mismatch_row.detail, "expected 200");

        // TLS expiry badge thresholds match alerts.rs (<= 14 d warn, <= 3 d crit).
        assert_eq!(format_tls_badge(None), ("".into(), 0));
        assert_eq!(format_tls_badge(Some(60)), ("".into(), 0));
        assert_eq!(format_tls_badge(Some(15)), ("".into(), 0));
        assert_eq!(format_tls_badge(Some(14)), ("TLS 14d".into(), 1));
        assert_eq!(format_tls_badge(Some(4)), ("TLS 4d".into(), 1));
        assert_eq!(format_tls_badge(Some(3)), ("TLS 3d".into(), 2));
        assert_eq!(format_tls_badge(Some(0)), ("TLS 0d".into(), 2));
        assert_eq!(format_tls_badge(Some(-1)), ("TLS expired".into(), 2));
        assert_eq!(format_tls_badge(Some(-10)), ("TLS expired".into(), 2));

        // Uptime percentage formatting and severity banding.
        assert_eq!(format_uptime_badge(None), ("".into(), 0));
        assert_eq!(format_uptime_badge(Some(f64::NAN)), ("".into(), 0));
        assert_eq!(format_uptime_badge(Some(100.0)), ("100%".into(), 0));
        assert_eq!(format_uptime_badge(Some(99.96)), ("100%".into(), 0));
        assert_eq!(format_uptime_badge(Some(99.0)), ("99.0%".into(), 0));
        assert_eq!(format_uptime_badge(Some(98.96)), ("99.0%".into(), 0));
        assert_eq!(format_uptime_badge(Some(98.9)), ("98.9%".into(), 1));
        assert_eq!(format_uptime_badge(Some(90.0)), ("90.0%".into(), 1));
        assert_eq!(format_uptime_badge(Some(89.96)), ("90.0%".into(), 1));
        assert_eq!(format_uptime_badge(Some(89.9)), ("89.9%".into(), 2));
        assert_eq!(format_uptime_badge(Some(0.0)), ("0%".into(), 2));
    }

    #[test]
    fn the_verdict_is_the_worst_of_the_checks() {
        let rows = |probes: &[ProbeResult]| probes.iter().map(service_row).collect::<Vec<_>>();
        assert_eq!(overall(&[]).1, "CHECKING");
        assert_eq!(
            overall(&rows(&[probe(true, 1), probe(true, 2)])).1,
            "ALL OPERATIONAL"
        );
        assert_eq!(
            overall(&rows(&[probe(true, 1), probe(true, 900)])).1,
            "DEGRADED"
        );
        assert_eq!(
            overall(&rows(&[probe(false, 1), probe(true, 900)])).1,
            "1 DOWN"
        );
        assert_eq!(overall(&rows(&[probe(false, 1)])).1, "ALL DOWN");
    }

    #[test]
    fn history_keeps_up_to_fifteen_minutes_and_slices_by_span() {
        use crate::config::SparkSpan;

        let mut history = History::default();
        let mut snapshot = Snapshot::default();
        for second in 0..950 {
            snapshot.cpu.usage = f64::from(second % 100);
            history.remember(&snapshot);
        }
        // Full backing caps at 900 samples (15 minutes).
        assert_eq!(history.of(Series::Cpu).len(), 900);
        assert_eq!(history.of(Series::Cpu)[0], 50.0);
        assert_eq!(history.of(Series::Cpu)[899], 49.0);

        // Default 1m span shows only the trailing 60 readings.
        assert_eq!(history.visible_of(Series::Cpu).len(), 60);
        assert_eq!(history.visible_of(Series::Cpu)[0], 90.0);
        assert_eq!(history.visible_of(Series::Cpu)[59], 49.0);
        assert_eq!(history.top(Series::Cpu), 99.0 * 1.15);
        assert_eq!(history.top(Series::Memory), 100.0);

        // Switching to 5m and 15m exposes 300 and 900 samples immediately.
        history.set_span(SparkSpan::FiveMinutes);
        assert_eq!(history.visible_of(Series::Cpu).len(), 300);
        history.set_span(SparkSpan::FifteenMinutes);
        assert_eq!(history.visible_of(Series::Cpu).len(), 900);

        // Scale follows the active span's visible window rather than older spikes.
        let mut quiet = History::default();
        let mut s = Snapshot::default();
        s.cpu.usage = 90.0;
        quiet.remember(&s);
        s.cpu.usage = 10.0;
        for _ in 0..60 {
            quiet.remember(&s);
        }
        // In 1m view, the 90% spike is outside the last 60 ticks so floor 25% applies.
        assert_eq!(quiet.top(Series::Cpu), 25.0);
        // Switching to 5m brings the 90% spike into view and raises the scale.
        quiet.set_span(SparkSpan::FiveMinutes);
        assert_eq!(quiet.top(Series::Cpu), 90.0 * 1.15);
    }

    #[test]
    fn sent_and_received_share_a_scale() {
        let mut history = History::default();
        let mut snapshot = Snapshot::default();
        snapshot.network.rx_bytes_per_sec = 1_000_000;
        snapshot.network.tx_bytes_per_sec = 10;
        history.remember(&snapshot);
        assert_eq!(history.top(Series::Sent), history.top(Series::Received));
        assert_eq!(history.top(Series::Sent), 1_000_000.0 * 1.15);
    }

    #[test]
    fn non_finite_process_figures_stay_clean() {
        let mut snapshot = Snapshot::default();
        snapshot.cpu.cores = 4;
        snapshot.processes_by_cpu.push(ProcessCpu {
            pid: 1,
            name: "glitch".into(),
            username: "chris".into(),
            cpu: f64::NAN,
            mem: f64::INFINITY,
            gpu: Some(f64::NAN),
            count: Some(3),
            member_pids: vec![1, 5, 9],
        });
        snapshot.processes_by_gpu.push(Process {
            pid: 2,
            name: "game".into(),
            username: "chris".into(),
            cpu: 40.0,
            mem: 512.0,
            gpu: Some(64.2),
            count: None,
            member_pids: vec![2],
        });
        let (by_cpu, by_gpu, _) = process_rows(&snapshot);
        assert_eq!(by_cpu[0].name, "GLITCH (3)");
        assert_eq!(by_cpu[0].cpu, "");
        assert_eq!(by_cpu[0].gpu, "");
        assert_eq!(by_cpu[0].mem, "–");
        assert_eq!(by_cpu[0].mem_unit, "");
        assert_eq!(by_cpu[0].share, 2.0);
        assert_eq!(by_gpu[0].cpu, "10.0");
        assert_eq!(by_gpu[0].gpu, "64.2");
    }

    #[test]
    fn history_seeds_from_shared_ring_up_to_fifteen_minutes_and_formats_hover_readouts() {
        use super::{HISTORY_CAPACITY, config_to_ui_spark_span, ui_to_config_spark_span};
        use crate::config::SparkSpan;
        use crate::native::ui::SparkSpan as UiSparkSpan;

        for (cfg, ui) in [
            (SparkSpan::OneMinute, UiSparkSpan::OneMinute),
            (SparkSpan::FiveMinutes, UiSparkSpan::FiveMinutes),
            (SparkSpan::FifteenMinutes, UiSparkSpan::FifteenMinutes),
        ] {
            assert_eq!(config_to_ui_spark_span(cfg), ui);
            assert_eq!(ui_to_config_spark_span(ui), cfg);
        }

        let store = crate::history::HistoryStore::with_capacity(HISTORY_CAPACITY);
        let mut snapshot = Snapshot::default();
        snapshot.disks.push(DiskInfo {
            device: "C:\\".into(),
            mountpoint: "C:\\".into(),
            total: 500.0,
            io: Some(DiskIo {
                read_bytes_per_sec: 1000,
                write_bytes_per_sec: 500,
                read_iops: 1,
                write_iops: 1,
                ..DiskIo::default()
            }),
            ..DiskInfo::default()
        });
        snapshot.gpus = vec![
            Gpu {
                name: "NVIDIA RTX 4080".into(),
                usage: 50.0,
                temp: 64.0,
                ..Gpu::default()
            },
            Gpu {
                name: "Intel UHD".into(),
                usage: 10.0,
                temp: 44.0,
                ..Gpu::default()
            },
        ];
        snapshot.gpu = snapshot.gpus.first().cloned();
        for i in 1..=350u64 {
            snapshot.cpu.usage = (i % 100) as f64;
            snapshot.cpu.temp = 45.0 + (i % 20) as f64;
            snapshot.mem.percent = 40.0;
            snapshot.network.rx_bytes_per_sec = i * 1000;
            snapshot.network.tx_bytes_per_sec = i * 500;
            snapshot.gpus[0].usage = 50.0;
            snapshot.gpus[0].temp = 64.0;
            snapshot.gpus[1].usage = 12.0;
            snapshot.gpus[1].temp = 0.0; // secondary GPU has no temp sensor
            snapshot.gpu = snapshot.gpus.first().cloned();
            store.record_at(i * 1000, &snapshot);
        }

        let mut history = History::default();
        assert!(history.seed(&store.tail(HISTORY_CAPACITY), &snapshot));
        assert_eq!(history.of(Series::Cpu).len(), 350);
        assert_eq!(history.visible_of(Series::Cpu).len(), 60);
        assert_eq!(history.of(Series::Disk(0)).len(), 350);
        assert!(history.has_cpu_temp_series());
        assert!(history.has_gpu_temp_series());
        assert_eq!(history.top(Series::CpuTemp), 100.0);
        assert_eq!(history.top(Series::GpuTemp), 100.0);

        // Switching to secondary GPU #1 (which has no temp sensor) keeps CPU
        // temp series available while GPU temp series falls back cleanly.
        history.set_selected_gpu(1);
        assert!(!history.has_gpu_temp_series());
        let gpu1_tip = history.format_inspection(Series::Gpu, None, 1.0);
        assert!(gpu1_tip.starts_with("GPU #1 12.0% (now)"), "{gpu1_tip}");

        history.set_selected_gpu(0);
        let cpu_tip = history.format_inspection(Series::Cpu, None, 1.0);
        assert!(cpu_tip.starts_with("CPU 50.0% (now) · avg "), "{cpu_tip}");
        let cpu_temp_tip = history.format_inspection(Series::CpuTemp, None, 1.0);
        assert!(
            cpu_temp_tip.starts_with("CPU 55 °C (now) · avg ") && cpu_temp_tip.ends_with(" °C"),
            "{cpu_temp_tip}"
        );
        let gpu_temp_tip = history.format_inspection(Series::GpuTemp, None, 1.0);
        assert!(
            gpu_temp_tip.starts_with("GPU #0 64 °C (now)"),
            "{gpu_temp_tip}"
        );
        // Switching display unit to Fahrenheit converts tooltips without altering
        // the canonical Celsius ring or scale.
        history.set_temp_unit(ConfigTempUnit::Fahrenheit);
        let cpu_temp_f = history.format_inspection(Series::CpuTemp, None, 1.0);
        assert!(
            cpu_temp_f.starts_with("CPU 131 °F (now) · avg ") && cpu_temp_f.ends_with(" °F"),
            "{cpu_temp_f}"
        );
        let gpu_temp_f = history.format_inspection(Series::GpuTemp, None, 1.0);
        assert!(
            gpu_temp_f.starts_with("GPU #0 147 °F (now)"),
            "{gpu_temp_f}"
        );
        assert_eq!(history.top(Series::CpuTemp), 100.0);
        history.set_temp_unit(ConfigTempUnit::Celsius);
        let mem_tip = history.format_inspection(Series::Memory, None, 1.0);
        assert_eq!(mem_tip, "RAM 40.0% (now) · avg 40.0% · peak 40.0%");
        let disk_tip = history.format_inspection(Series::Disk(0), None, 1.0);
        assert!(
            disk_tip.starts_with("C: 1.5 KB/s (now) · peak "),
            "{disk_tip}"
        );
        let net_tip = history.format_inspection(Series::Received, Some(Series::Sent), 1.0);
        assert!(
            net_tip.contains("↓ ") && net_tip.contains("↑ ") && net_tip.contains("· peak ↓ "),
            "{net_tip}"
        );

        // Empty store returns false on seed and formats empty inspection strings.
        let empty = crate::history::HistoryStore::default();
        let mut fresh = History::default();
        assert!(!fresh.seed(&empty.tail(HISTORY_CAPACITY), &snapshot));
        assert!(!fresh.has_cpu_temp_series());
        assert!(!fresh.has_gpu_temp_series());
        assert_eq!(fresh.format_inspection(Series::Cpu, None, 0.5), "");
    }

    #[test]
    fn battery_drive_temp_and_swap_helpers_handle_bands_and_non_finite_values() {
        use super::{
            battery_band, battery_detail, battery_percent, format_mins, memory_detail_and_swap,
            memory_slots, reading_band,
        };
        use crate::config::TempThresholds;
        use crate::native::ui::ReadingBand;
        use crate::snapshot::Battery;

        assert_eq!(format_mins(45), "45m");
        assert_eq!(format_mins(120), "2h");
        assert_eq!(format_mins(135), "2h 15m");

        let temps = TempThresholds::default();
        assert_eq!(reading_band(temps.disk.band(54.9)), ReadingBand::Normal);
        assert_eq!(reading_band(temps.disk.band(55.0)), ReadingBand::Warning);
        assert_eq!(reading_band(temps.disk.band(64.9)), ReadingBand::Warning);
        assert_eq!(reading_band(temps.disk.band(65.0)), ReadingBand::Critical);
        assert_eq!(reading_band(temps.cpu.band(74.9)), ReadingBand::Normal);
        assert_eq!(reading_band(temps.cpu.band(75.0)), ReadingBand::Warning);
        assert_eq!(reading_band(temps.cpu.band(90.0)), ReadingBand::Critical);
        assert_eq!(reading_band(temps.gpu.band(79.9)), ReadingBand::Normal);
        assert_eq!(reading_band(temps.gpu.band(80.0)), ReadingBand::Warning);
        assert_eq!(reading_band(temps.gpu.band(92.0)), ReadingBand::Critical);

        let discharging_low = Battery {
            percent: 9.0,
            state: "discharging".into(),
            ac_plugged: false,
            time_remaining_mins: Some(25),
        };
        assert_eq!(battery_band(&discharging_low), ReadingBand::Critical);
        assert_eq!(battery_detail(&discharging_low), "On battery · 25m");

        let discharging_warn = Battery {
            percent: 18.0,
            state: "discharging".into(),
            ac_plugged: false,
            time_remaining_mins: None,
        };
        assert_eq!(battery_band(&discharging_warn), ReadingBand::Warning);
        assert_eq!(battery_detail(&discharging_warn), "On battery");

        let charging_low = Battery {
            percent: 5.0,
            state: "charging".into(),
            ac_plugged: true,
            time_remaining_mins: Some(90),
        };
        assert_eq!(battery_band(&charging_low), ReadingBand::Normal);
        assert_eq!(battery_detail(&charging_low), "Charging · 1h 30m");

        assert_eq!(super::short_rate(-1.0), "0B");
        assert_eq!(super::short_rate(f64::NAN), "0B");
        assert_eq!(super::short_rate(512.0), "512B");
        assert_eq!(super::short_rate(2048.0), "2K");
        assert_eq!(super::short_rate(1.5 * 1024.0 * 1024.0), "1.5M");
        assert_eq!(super::short_rate(2.25 * 1024.0 * 1024.0 * 1024.0), "2.2G");

        let nan_battery = Battery {
            percent: f64::NAN,
            state: "unknown".into(),
            ac_plugged: false,
            time_remaining_mins: None,
        };
        assert_eq!(battery_percent(nan_battery.percent), None);
        assert_eq!(battery_band(&nan_battery), ReadingBand::Normal);

        let usage = Usage::of(14.2, 31.9, 17.7);
        assert_eq!(
            memory_detail_and_swap(&usage, 0.0, 0.0, 0.0),
            (
                "14.2 / 31.9 GiB · 17.7 free".into(),
                String::new(),
                ReadingBand::Normal
            )
        );
        assert_eq!(
            memory_detail_and_swap(&usage, 8.0, 1.4, 17.5),
            (
                "14.2 / 31.9 GiB".into(),
                "swap 1.4 GiB (18%)".into(),
                ReadingBand::Normal
            )
        );
        assert_eq!(
            memory_detail_and_swap(&usage, 8.0, 6.8, 85.0),
            (
                "14.2 / 31.9 GiB".into(),
                "swap 6.8 GiB (85%)".into(),
                ReadingBand::Warning
            )
        );
        assert_eq!(
            memory_detail_and_swap(&usage, 8.0, 7.8, 97.5),
            (
                "14.2 / 31.9 GiB".into(),
                "swap 7.8 GiB (98%)".into(),
                ReadingBand::Critical
            )
        );
        assert_eq!(
            memory_detail_and_swap(&usage, f64::NAN, f64::INFINITY, f64::NAN),
            (
                "14.2 / 31.9 GiB · 17.7 free".into(),
                String::new(),
                ReadingBand::Normal
            )
        );
        assert_eq!(memory_slots(Some(2), Some(4)), "2/4 slots");
        assert_eq!(memory_slots(Some(0), Some(4)), "");
        assert_eq!(memory_slots(Some(2), Some(0)), "");
        assert_eq!(memory_slots(None, Some(4)), "");
    }

    #[test]
    fn multi_gpu_rows_and_expanded_disk_io_format_cleanly() {
        use super::{
            PRIMARY_DISK_KEY, clamped_gpu_index, disk_rows, format_await_ms, format_iops,
            gpu_adapter_rows, gpu_power_and_fan, readable_gpus,
        };
        use crate::native::ui::ReadingBand;
        use crate::snapshot::GpuMemory;

        assert_eq!(format_iops(0), "0");
        assert_eq!(format_iops(9_999), "9999");
        assert_eq!(format_iops(12_400), "12.4k");

        assert_eq!(format_await_ms(None), "");
        assert_eq!(format_await_ms(Some(0.0)), "");
        assert_eq!(format_await_ms(Some(f64::NAN)), "");
        assert_eq!(format_await_ms(Some(0.02)), "<0.1 ms");
        assert_eq!(format_await_ms(Some(1.35)), "1.4 ms");
        assert_eq!(format_await_ms(Some(124.6)), "125 ms");

        assert_eq!(
            gpu_power_and_fan(Some(145.4), Some(1420)),
            "145 W · 1420 RPM"
        );
        assert_eq!(gpu_power_and_fan(Some(75.0), None), "75 W");
        assert_eq!(gpu_power_and_fan(None, Some(1200)), "1200 RPM");
        assert_eq!(gpu_power_and_fan(Some(0.0), Some(0)), "");

        assert_eq!(clamped_gpu_index(3, 2), 1);
        assert_eq!(clamped_gpu_index(1, 0), 0);

        let mut snap = Snapshot::default();
        snap.gpus = vec![
            Gpu {
                name: "NVIDIA GeForce RTX 4080".into(),
                usage: 88.0,
                temp: 74.0,
                mem: GpuMemory {
                    total: 16.0,
                    used: 6.4,
                    free: 9.6,
                    percent: 40.0,
                },
                power_watts: Some(220.0),
                fan_rpm: Some(1650),
            },
            Gpu {
                name: "Intel UHD Graphics 770".into(),
                usage: 12.5,
                temp: 0.0,
                mem: GpuMemory {
                    total: 0.5,
                    used: 0.1,
                    free: 0.4,
                    percent: 20.0,
                },
                power_watts: None,
                fan_rpm: None,
            },
        ];
        snap.gpu = snap.gpus.first().cloned();
        let gpus = readable_gpus(&snap);
        assert_eq!(gpus.len(), 2);
        let rows = gpu_adapter_rows(&gpus, 1, &snap, ConfigTempUnit::Celsius);
        assert_eq!(rows[0].badge.as_str(), "#0");
        assert_eq!(rows[0].name.as_str(), "GeForce RTX 4080");
        assert_eq!(rows[0].value.as_str(), "88.0%");
        assert_eq!(rows[0].band, ReadingBand::Warning);
        assert_eq!(rows[0].vram.as_str(), "6.4 / 16.0 GiB");
        assert_eq!(rows[0].temp.as_str(), "74 °C");
        assert_eq!(rows[0].extra.as_str(), "220 W · 1650 RPM");
        assert!(!rows[0].selected);
        assert_eq!(rows[1].badge.as_str(), "#1");
        assert_eq!(rows[1].name.as_str(), "UHD Graphics 770");
        assert_eq!(rows[1].temp.as_str(), "");
        assert_eq!(rows[1].extra.as_str(), "");
        assert!(rows[1].selected);

        // Fahrenheit display preserves the canonical Celsius temperature band.
        let rows_f = gpu_adapter_rows(&gpus, 1, &snap, ConfigTempUnit::Fahrenheit);
        assert_eq!(rows_f[0].temp.as_str(), "165 °F");
        assert_eq!(rows_f[0].temp_band, rows[0].temp_band);

        // Zero-VRAM adapters omit the VRAM label cleanly rather than printing "0.0 / 0.0 MiB".
        snap.gpus[1].mem = GpuMemory::default();
        let zero_vram_rows =
            gpu_adapter_rows(&readable_gpus(&snap), 0, &snap, ConfigTempUnit::Celsius);
        assert_eq!(zero_vram_rows[1].vram.as_str(), "");

        // Multi-GPU sparkline switches cleanly between #0 and #1, and clamps
        // out-of-range indices to the last available GPU (matching ``show_gpu``).
        let mut history = History::default();
        history.remember(&snap);
        history.remember(&snap);
        assert_eq!(history.of(Series::Gpu), [88.0, 88.0]);
        history.set_selected_gpu(1);
        assert_eq!(history.of(Series::Gpu), [12.5, 12.5]);
        history.set_selected_gpu(5);
        assert_eq!(history.of(Series::Gpu), [12.5, 12.5]);
        // When secondary GPU is unplugged, ``gpu_count`` drops to 1 and falls back to #0.
        snap.gpus.truncate(1);
        history.remember(&snap);
        assert_eq!(history.of(Series::Gpu), [88.0, 88.0, 88.0]);

        // Expanded Disk I/O drawer formats split R/W, IOPS, await, queue depth, and fstype
        // only for expanded keys, leaving collapsed rows blank.
        snap.disks = vec![
            DiskInfo {
                device: "C:\\".into(),
                mountpoint: "C:\\".into(),
                label: "Windows".into(),
                fstype: "ntfs".into(),
                total: 500.0,
                used: 250.0,
                free: 250.0,
                percent: 50.0,
                io: Some(DiskIo {
                    read_bytes_per_sec: 2 * 1024 * 1024,
                    write_bytes_per_sec: 512 * 1024,
                    read_iops: 12_400,
                    write_iops: 85,
                    busy_percent: Some(32.0),
                    avg_await_ms: Some(1.8),
                    queue_depth: Some(4),
                }),
                temp: Some(41.0),
            },
            DiskInfo {
                device: "E:\\".into(),
                mountpoint: "E:\\".into(),
                label: "USB".into(),
                fstype: "exFAT".into(),
                total: 128.0,
                used: 32.0,
                free: 96.0,
                percent: 25.0,
                io: None,
                temp: None,
            },
        ];
        let collapsed = disk_rows(&snap, &[], ConfigTempUnit::Celsius);
        assert!(collapsed[0].expandable);
        assert!(!collapsed[0].expanded);
        assert_eq!(collapsed[0].read_rate.as_str(), "");
        assert_eq!(collapsed[0].fstype.as_str(), "");

        let expanded = disk_rows(
            &snap,
            &["C:\\".into(), "E:\\".into()],
            ConfigTempUnit::Celsius,
        );
        assert!(expanded[0].expanded);
        assert!(expanded[0].has_io);
        assert_eq!(expanded[0].fstype.as_str(), "NTFS");
        assert_eq!(expanded[0].read_rate.as_str(), "2.00 MB/s");
        assert_eq!(expanded[0].write_rate.as_str(), "512.0 KB/s");
        assert_eq!(expanded[0].iops.as_str(), "12.4k R · 85 W");
        assert_eq!(expanded[0].await_ms.as_str(), "1.8 ms");
        assert_eq!(expanded[0].queue_depth.as_str(), "4");

        assert!(expanded[1].expanded);
        assert!(!expanded[1].has_io);
        assert_eq!(expanded[1].fstype.as_str(), "EXFAT");

        // Fallback single-disk mode uses PRIMARY_DISK_KEY cleanly.
        snap.disks.clear();
        snap.disk.total = 250.0;
        snap.disk_io.read_bytes_per_sec = 1024;
        let fallback = disk_rows(&snap, &[PRIMARY_DISK_KEY.into()], ConfigTempUnit::Celsius);
        assert_eq!(fallback[0].key.as_str(), PRIMARY_DISK_KEY);
        assert!(fallback[0].expanded);
        assert!(fallback[0].has_io);
        assert_eq!(fallback[0].read_rate.as_str(), "1.0 KB/s");
    }

    #[test]
    fn cpu_cores_and_network_interfaces_format_cleanly() {
        use crate::native::ui::ReadingBand;
        use crate::snapshot::NetInterface;

        assert_eq!(super::format_link_speed(None), "");
        assert_eq!(super::format_link_speed(Some(0)), "");
        assert_eq!(super::format_link_speed(Some(100)), "100 Mbps");
        assert_eq!(super::format_link_speed(Some(1000)), "1 Gbps");
        assert_eq!(super::format_link_speed(Some(2500)), "2.5 Gbps");

        assert_eq!(super::format_net_issue(0, 0), "");
        assert_eq!(super::format_net_issue(4, 0), "4 drop");
        assert_eq!(super::format_net_issue(0, 2), "2 err");
        assert_eq!(super::format_net_issue(4, 2), "4 drop · 2 err");

        let mut snap = Snapshot::default();
        snap.cpu.per_core = vec![12.4, 84.0, 96.2, f32::NAN];
        let cores = super::cpu_core_rows(&snap);
        assert_eq!(cores.len(), 4);
        assert_eq!(cores[0].label.as_str(), "C0");
        assert_eq!(cores[0].value.as_str(), "12%");
        assert_eq!(cores[0].band, ReadingBand::Normal);
        assert_eq!(cores[1].band, ReadingBand::Warning);
        assert_eq!(cores[2].band, ReadingBand::Critical);
        assert_eq!(cores[3].value.as_str(), "0%");
        assert_eq!(cores[3].share, 0.0);

        snap.network_interfaces = vec![
            NetInterface {
                name: "Ethernet".into(),
                rx_bytes_per_sec: 1_536_000,
                tx_bytes_per_sec: 512_000,
                speed_mbps: Some(2500),
                error_in: 0,
                error_out: 0,
                dropin: 0,
                dropout: 0,
            },
            NetInterface {
                name: "Wi-Fi".into(),
                rx_bytes_per_sec: 0,
                tx_bytes_per_sec: 0,
                speed_mbps: None,
                error_in: 1,
                error_out: 0,
                dropin: 2,
                dropout: 1,
            },
        ];
        let ifaces = super::net_interface_rows(&snap);
        assert_eq!(ifaces.len(), 2);
        assert_eq!(ifaces[0].name.as_str(), "Ethernet");
        assert_eq!(ifaces[0].speed.as_str(), "2.5 Gbps");
        assert_eq!(ifaces[0].issue.as_str(), "");
        assert!(ifaces[0].down.starts_with("↓ "));
        assert!(ifaces[0].up.starts_with("↑ "));
        assert_eq!(ifaces[1].speed.as_str(), "");
        assert_eq!(ifaces[1].issue.as_str(), "3 drop · 1 err");
    }

    #[test]
    fn alerts_banner_and_incident_rows_format_and_prioritise_active_first() {
        use crate::alerts::{AlertSeverity, EventsResponse, Incident, IncidentProcess};

        let now = 1_700_000_600_000u64;
        let resolved = Incident {
            id: 2,
            metric: "disk".into(),
            target: "D:\\".into(),
            severity: AlertSeverity::Warning,
            active: false,
            started_ms: now - 300_000,
            resolved_ms: Some(now - 240_000),
            peak: 86.2,
            threshold: 80.0,
            unit: "%".into(),
            message: "Disk D:\\ reached 86.2% (warning >= 80%)".into(),
            top_processes: Vec::new(),
        };
        let active = Incident {
            id: 1,
            metric: "cpu_temp".into(),
            target: String::new(),
            severity: AlertSeverity::Critical,
            active: true,
            started_ms: now - 95_000,
            resolved_ms: None,
            peak: 93.4,
            threshold: 90.0,
            unit: "°C".into(),
            message: "CPU temperature reached 93.4 °C (critical >= 90 °C)".into(),
            top_processes: vec![
                IncidentProcess {
                    pid: 100,
                    name: "rustc".into(),
                    value: 64.2,
                    unit: "%",
                },
                IncidentProcess {
                    pid: 200,
                    name: "chrome".into(),
                    value: 12.0,
                    unit: "%",
                },
            ],
        };

        // Even when the resolved incident is newer (listed first), active rows
        // appear first in the compact drawer.
        let rows = super::incident_rows(&[resolved.clone(), active.clone()], now);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].active);
        assert_eq!(rows[0].severity, 2);
        assert_eq!(rows[0].badge.as_str(), "CRIT");
        assert_eq!(rows[0].timing.as_str(), "1m ago · ongoing 1m 35s");
        assert_eq!(rows[0].onset.as_str(), "At onset: rustc 64.2% · chrome 12%");

        assert!(!rows[1].active);
        assert_eq!(rows[1].severity, 0);
        assert_eq!(rows[1].badge.as_str(), "OK");
        assert_eq!(rows[1].timing.as_str(), "5m ago · lasted 1m");
        assert_eq!(rows[1].onset.as_str(), "");

        // Linux PSI incidents use metric "pressure" and include their target.
        let psi = Incident {
            id: 3,
            metric: "pressure".into(),
            target: "CPU".into(),
            severity: AlertSeverity::Warning,
            active: true,
            started_ms: now - 7_200_000,
            resolved_ms: None,
            peak: 31.0,
            threshold: 25.0,
            unit: "%".into(),
            message: "CPU stall pressure reached 31.0% (warning >= 25%)".into(),
            top_processes: Vec::new(),
        };
        let psi_resp = EventsResponse {
            now_ms: now,
            active_count: 1,
            severity: "warning",
            snoozed_until_ms: None,
            events: vec![psi.clone()],
        };
        assert_eq!(
            super::alerts_summary(&psi_resp, None),
            "1 active · PSI stall (CPU)"
        );
        let psi_rows = super::incident_rows(&[psi], now);
        assert_eq!(psi_rows[0].timing.as_str(), "2h ago · ongoing 2h");

        let active_resp = EventsResponse {
            now_ms: now,
            active_count: 1,
            severity: "critical",
            snoozed_until_ms: None,
            events: vec![resolved.clone(), active.clone()],
        };
        assert_eq!(
            super::alerts_summary(&active_resp, None),
            "1 active · CPU temp"
        );
        assert_eq!(
            super::alerts_summary(&active_resp, Some("28m")),
            "1 active · CPU temp · Muted 28m"
        );

        let muted_only = EventsResponse {
            now_ms: now,
            active_count: 0,
            severity: "ok",
            snoozed_until_ms: Some(now + 28 * 60_000),
            events: vec![resolved],
        };
        assert_eq!(
            super::alerts_summary(&muted_only, Some("28m")),
            "Alerts muted · 28m left"
        );
        assert_eq!(
            super::alerts_summary(&muted_only, None),
            "All clear · 1 recent"
        );
    }

    #[test]
    fn server_status_view_formats_serving_stopped_and_error_states() {
        use super::{server_state, server_status_view};
        use crate::supervisor::Status;

        let serving = Status {
            serving: true,
            listen: Some("127.0.0.1:4500".into()),
            url: Some("http://127.0.0.1:4500".into()),
            ..Status::default()
        };
        assert_eq!(
            server_status_view(&serving, 0),
            (
                server_state::SERVING,
                "Serving · 127.0.0.1:4500 · 0 connected".into()
            )
        );
        assert_eq!(
            server_status_view(&serving, 2),
            (
                server_state::SERVING,
                "Serving · 127.0.0.1:4500 · 2 connected".into()
            )
        );

        let url_only = Status {
            serving: true,
            url: Some("http://127.0.0.1:4500".into()),
            ..Status::default()
        };
        assert_eq!(
            server_status_view(&url_only, 1),
            (
                server_state::SERVING,
                "Serving · http://127.0.0.1:4500 · 1 connected".into()
            )
        );

        let bare_serving = Status {
            serving: true,
            ..Status::default()
        };
        assert_eq!(
            server_status_view(&bare_serving, 3),
            (server_state::SERVING, "Serving · 3 connected".into())
        );

        let stopped = Status::default();
        assert_eq!(
            server_status_view(&stopped, 0),
            (
                server_state::STOPPED,
                "Server stopped · Open Settings".into()
            )
        );

        let failed = Status {
            serving: false,
            error: Some("port 4500 is in use".into()),
            ..Status::default()
        };
        assert_eq!(
            server_status_view(&failed, 0),
            (server_state::ERROR, "Server error · Open Settings".into())
        );

        // Blank error strings count as stopped rather than an error.
        let blank_error = Status {
            serving: false,
            error: Some("   ".into()),
            ..Status::default()
        };
        assert_eq!(
            server_status_view(&blank_error, 0),
            (
                server_state::STOPPED,
                "Server stopped · Open Settings".into()
            )
        );
    }

    #[test]
    fn process_detail_and_grouped_instances_format_cleanly() {
        use super::{process_detail, process_instances};

        assert_eq!(process_detail(4096, None, "chris"), "PID 4096 · chris");
        assert_eq!(process_detail(4096, None, "   "), "PID 4096");
        assert_eq!(
            process_detail(4096, Some(8), "chris"),
            "Lead PID 4096 · 8 instances · chris"
        );
        assert_eq!(
            process_detail(4096, Some(2), ""),
            "Lead PID 4096 · 2 instances"
        );
        assert_eq!(process_detail(0, None, "SYSTEM"), "SYSTEM");
        assert_eq!(process_detail(0, None, ""), "PID unavailable");

        // Single-instance or missing member list omits the second line.
        assert_eq!(process_instances(None, &[1024]), "");
        assert_eq!(process_instances(Some(1), &[1024]), "");
        assert_eq!(process_instances(Some(3), &[1024]), "");
        assert_eq!(process_instances(Some(3), &[]), "");

        // Up to 5 member PIDs shown inline; larger groups append (+N).
        assert_eq!(
            process_instances(Some(3), &[4096, 1024, 2048]),
            "PIDs 4096, 1024, 2048"
        );
        assert_eq!(
            process_instances(Some(8), &[4096, 1024, 2048, 3072, 5120]),
            "PIDs 4096, 1024, 2048, 3072, 5120 (+3)"
        );
    }

    #[test]
    fn hud_vram_share_and_alert_view_helpers_handle_edges() {
        use super::{clamp_share, hud_alert_view, short_vram, status, vram_percent};
        use crate::snapshot::GpuMemory;

        // ``clamp_share`` guards NaN/Inf and bounds to [0, 100].
        assert_eq!(clamp_share(f64::NAN), 0.0);
        assert_eq!(clamp_share(f64::INFINITY), 0.0);
        assert_eq!(clamp_share(-5.0), 0.0);
        assert_eq!(clamp_share(42.5), 42.5);
        assert_eq!(clamp_share(140.0), 100.0);

        // ``short_vram`` handles whole GiB, fractional GiB, sub-GiB MiB, and invalid inputs.
        assert_eq!(short_vram(2.6, 8.0), "2.6/8G");
        assert_eq!(short_vram(11.5, 12.0), "11.5/12G");
        assert_eq!(short_vram(0.8, 11.5), "0.8/11.5G");
        assert_eq!(short_vram(-0.2, 8.0), "0.0/8G");
        assert_eq!(short_vram(0.25, 0.5), "256/512M");
        assert_eq!(short_vram(1.0, 0.0), "");
        assert_eq!(short_vram(f64::NAN, 8.0), "");
        assert_eq!(short_vram(1.0, f64::INFINITY), "");

        // ``vram_percent`` prefers finite percent and falls back cleanly to used/total.
        assert_eq!(
            vram_percent(&GpuMemory {
                used: 4.0,
                total: 8.0,
                free: 4.0,
                percent: 52.0,
            }),
            52.0
        );
        assert_eq!(
            vram_percent(&GpuMemory {
                used: 6.0,
                total: 8.0,
                free: 2.0,
                percent: f64::NAN,
            }),
            75.0
        );
        assert_eq!(
            vram_percent(&GpuMemory {
                used: 0.0,
                total: 0.0,
                free: 0.0,
                percent: f64::NAN,
            }),
            0.0
        );

        // ``hud_alert_view`` hides when all clear and escalates to worst severity.
        assert_eq!(
            hud_alert_view(0, 0, "All clear", status::ONLINE, "ALL OPERATIONAL"),
            (0, String::new())
        );
        assert_eq!(
            hud_alert_view(
                1,
                1,
                "1 active · CPU usage",
                status::ONLINE,
                "ALL OPERATIONAL"
            ),
            (1, "1 active · CPU usage · Click to inspect".into())
        );
        assert_eq!(
            hud_alert_view(0, 0, "All clear", status::SLOW, "DEGRADED"),
            (1, "Services: DEGRADED · Click to inspect".into())
        );
        assert_eq!(
            hud_alert_view(0, 0, "All clear", status::OFFLINE, "1 DOWN"),
            (2, "Services: 1 DOWN · Click to inspect".into())
        );
        // Combined alert + degraded service picks the max severity and joins both.
        assert_eq!(
            hud_alert_view(1, 1, "1 active · CPU usage", status::OFFLINE, "1 DOWN"),
            (2, "1 active · CPU usage · Services: 1 DOWN".into())
        );
        assert_eq!(
            hud_alert_view(2, 2, "2 active alerts", status::SLOW, "DEGRADED"),
            (2, "2 active alerts · Services: DEGRADED".into())
        );
        // Long summary omits the click suffix so the pill stays crisp.
        let long_summary = "1 active · Slow service (https://very-long-hostname.example.com)";
        assert_eq!(
            hud_alert_view(1, 1, long_summary, status::ONLINE, "ALL OPERATIONAL"),
            (1, long_summary.into())
        );
    }

    #[test]
    fn secondary_disks_summary_and_rows_handle_edges() {
        use super::{secondary_disk_rows, secondary_disks_summary};
        use crate::native::ui::ReadingBand;
        use crate::snapshot::{DiskInfo, DiskIo};

        let snap = Snapshot::default();
        let d_drive = DiskInfo {
            device: "D:\\".into(),
            mountpoint: "D:\\".into(),
            label: "Games".into(),
            fstype: "NTFS".into(),
            total: 1000.0,
            used: 850.0,
            free: 150.0,
            percent: 85.0,
            io: Some(DiskIo {
                read_bytes_per_sec: 1024 * 1024,
                write_bytes_per_sec: 512 * 1024,
                ..DiskIo::default()
            }),
            temp: Some(58.0),
        };
        let e_drive = DiskInfo {
            device: "E:\\".into(),
            mountpoint: "E:\\".into(),
            label: String::new(),
            fstype: "exFAT".into(),
            total: 500.0,
            used: 100.0,
            free: 400.0,
            percent: 20.0,
            io: None,
            temp: None,
        };
        let nan_drive = DiskInfo {
            device: "F:\\".into(),
            mountpoint: "F:\\".into(),
            label: "Odd".into(),
            fstype: String::new(),
            total: f64::NAN,
            used: f64::INFINITY,
            free: f64::NAN,
            percent: f64::NAN,
            io: None,
            temp: Some(f64::NAN),
        };

        let summary = secondary_disks_summary(&[&d_drive, &e_drive, &nan_drive], &snap);
        assert_eq!(summary.value, "85.0");
        assert_eq!(summary.share, 85.0);
        assert_eq!(summary.band, ReadingBand::Warning);
        assert!(summary.detail.contains("1.50 MB/s"), "{}", summary.detail);

        let rows = secondary_disk_rows(
            &[&d_drive, &e_drive, &nan_drive],
            &snap,
            ConfigTempUnit::Celsius,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].value.as_str(), "85.0%");
        assert_eq!(rows[0].band, ReadingBand::Warning);
        assert_eq!(rows[0].temp.as_str(), "58 °C");
        assert_eq!(rows[0].temp_band, ReadingBand::Warning);
        assert_eq!(rows[1].temp.as_str(), "");
        assert_eq!(rows[2].share, 0.0);
        assert_eq!(rows[2].temp.as_str(), "");

        // Fahrenheit secondary rows convert the value while keeping the Celsius warning band.
        let rows_f = secondary_disk_rows(
            &[&d_drive, &e_drive, &nan_drive],
            &snap,
            ConfigTempUnit::Fahrenheit,
        );
        assert_eq!(rows_f[0].temp.as_str(), "136 °F");
        assert_eq!(rows_f[0].temp_band, ReadingBand::Warning);
    }
}
