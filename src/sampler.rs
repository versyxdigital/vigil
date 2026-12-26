use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use arc_swap::ArcSwap;
use bytes::Bytes;
use serde::Serialize;
use sysinfo::{
    CpuRefreshKind, DiskRefreshKind, Disks, MemoryRefreshKind, Networks, Pid, ProcessRefreshKind,
    ProcessesToUpdate, RefreshKind, System, Users,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Interval, MissedTickBehavior};

use crate::alerts::AlertEngine;
use crate::config::{AlertSettings, TempThresholds, UsageThresholds};
use crate::history::HistoryStore;
use crate::metrics;
use crate::metrics::cpu::Sensors;
use crate::metrics::disk::{DiskIoPrev, PhysicalDrives, VolumeIoPrev};
use crate::metrics::net::NetIoPrev;
use crate::snapshot::{Battery, Pressure, Process, ProcessCpu, Snapshot};

// Slow-tick cadences for the heavy or slow-moving refresh phases.
//
// All count ticks, and a tick is ``ws_push_interval`` (1 s by default):
// PROCESS_SCAN_EVERY = 5           → active top-N processes, CPU freq, PSI, Linux NIC speeds (5 s)
// DORMANT_PROCESS_SCAN_EVERY = 30  → idle/dormant fallback process scan when no viewers are active (30 s)
// BATTERY_REFRESH_EVERY = 15       → battery / AC status (15 s)
// DISK_TEMP_REFRESH_EVERY = 30     → drive/NVMe temperatures (30 s)
// DISK_LIST_REFRESH_EVERY = 60     → mount table & Windows physical-drive re-scan (60 s)
const PROCESS_SCAN_EVERY: u64 = 5;
const DORMANT_PROCESS_SCAN_EVERY: u64 = 30;
const BATTERY_REFRESH_EVERY: u64 = 15;
const DISK_TEMP_REFRESH_EVERY: u64 = 30;
const DISK_LIST_REFRESH_EVERY: u64 = 60;

/// Grace window after startup and after an HTTP API read during which full
/// process scans stay on the active 5-tick cadence.
const ACTIVE_HTTP_WINDOW_MS: u64 = 30_000;

/// Lock-free demand tracker telling the sampler whether any viewer is actively
/// inspecting telemetry so idle background runs can stretch heavy process scans
/// from 5 ticks to 30 ticks without delaying wake-ups.
pub struct SamplerDemand {
    started: std::time::Instant,
    ws_viewers: AtomicUsize,
    compact_processes_visible: AtomicBool,
    /// Monotonic milliseconds since ``started`` plus 1 (0 means never read).
    last_http_mono_ms_plus_one: AtomicU64,
}

impl Default for SamplerDemand {
    fn default() -> Self {
        Self::new()
    }
}

impl SamplerDemand {
    pub fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            ws_viewers: AtomicUsize::new(0),
            compact_processes_visible: AtomicBool::new(false),
            last_http_mono_ms_plus_one: AtomicU64::new(0),
        }
    }

    fn now_mono_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    /// Records a WebSocket viewer opening on either listener.
    pub fn ws_enter(&self) {
        self.ws_viewers.fetch_add(1, Ordering::AcqRel);
    }

    /// Records a WebSocket viewer closing on either listener.
    pub fn ws_leave(&self) {
        let mut n = self.ws_viewers.load(Ordering::Acquire);
        while let Some(next) = n.checked_sub(1) {
            match self.ws_viewers.compare_exchange_weak(
                n,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => n = current,
            }
        }
    }

    #[cfg(test)]
    pub fn ws_viewers(&self) -> usize {
        self.ws_viewers.load(Ordering::Acquire)
    }

    /// Records whether the native compact window is currently visible and
    /// displaying its process list (closed, minimised, or HUD strip → false).
    #[cfg(any(windows, test))]
    pub fn set_compact_processes(&self, visible: bool) {
        self.compact_processes_visible
            .store(visible, Ordering::Release);
    }

    #[cfg(all(windows, test))]
    pub fn compact_processes_visible(&self) -> bool {
        self.compact_processes_visible.load(Ordering::Acquire)
    }

    /// Records a recent HTTP API read (``/system``, ``/metrics``, etc.).
    pub fn note_http_read(&self) {
        self.last_http_mono_ms_plus_one
            .store(self.now_mono_ms().saturating_add(1), Ordering::Release);
    }

    /// Returns ``true`` when a live viewer or recent HTTP reader expects active
    /// 5-tick process scanning.
    pub fn is_active(&self) -> bool {
        self.is_active_at(self.now_mono_ms())
    }

    fn is_active_at(&self, now_ms: u64) -> bool {
        if now_ms < ACTIVE_HTTP_WINDOW_MS {
            return true;
        }
        if self.ws_viewers.load(Ordering::Acquire) > 0
            || self.compact_processes_visible.load(Ordering::Acquire)
        {
            return true;
        }
        let last = self.last_http_mono_ms_plus_one.load(Ordering::Acquire);
        last > 0 && now_ms.saturating_sub(last - 1) < ACTIVE_HTTP_WINDOW_MS
    }
}

/// Everything a tick reads from and carries over to the next. It is built
/// when the sampler starts and kept for as long as the loop runs: a new
/// tick rate keeps it too. Only a failed tick, which loses it, has a new
/// one built.
struct SamplerState {
    sys: System,
    disks: Disks,
    networks: Networks,
    sensors: Sensors,
    gpu: metrics::gpu::Reader,
    users: Users,
    cores: u32,
    physical_cores: Option<u32>,
    /// The processor's model and the memory fitted: read when the state
    /// is built, as neither changes while the machine runs.
    cpu_name: String,
    modules: metrics::smbios::Modules,
    /// Detected once at startup: ``Some`` only inside a memory-capped Linux
    /// cgroup v2 container (bare metal pays zero per-tick syscalls).
    cgroup_mem: Option<metrics::cgroup::CgroupMem>,
    disk_io_prev: Option<DiskIoPrev>,
    physical_drives: PhysicalDrives,
    /// The same for each listed volume's own counters.
    volume_io_prev: VolumeIoPrev,
    net_io_prev: Option<NetIoPrev>,
    tick: u64,
    /// Whether a dormant 5-tick mark skipped the full process scan so a
    /// newly arriving viewer or rising load triggers an immediate refresh.
    process_scan_deferred: bool,
    /// Whether the previous tick saw any metric nearing alert thresholds.
    last_near_threshold: bool,
    cached_processes: Vec<Process>,
    cached_processes_metric: String,
    cached_processes_by_cpu: Vec<ProcessCpu>,
    cached_processes_by_gpu: Vec<Process>,
    cached_pressure: Option<Pressure>,
    cached_battery: Option<Battery>,
    cached_disk_temps: HashMap<String, f64>,
    cached_linux_speeds: HashMap<String, u64>,
    /// Vigil's own cumulative CPU time at the last process scan, for
    /// accurate whole-machine self-CPU accounting across every OS.
    prev_self_cpu: Option<(std::time::Instant, u64)>,
}

/// Self-monitoring telemetry for Vigil's own observer-effect footprint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Footprint {
    /// Duration of the most recent sampler tick, in milliseconds.
    pub last_tick_ms: f64,
    /// Exponential moving average of sampler tick duration, in milliseconds.
    pub avg_tick_ms: f64,
    /// Vigil's own resident memory (working set on Windows), in MiB.
    pub rss_mib: f64,
    /// Vigil's own CPU share of the whole machine, in percent.
    pub cpu_percent: f64,
}

/// Lock-free atomic store for ``Footprint`` and sampler liveness, written
/// solely by the sampler.
pub struct SamplerStats {
    started: std::time::Instant,
    last_tick_us: AtomicU64,
    avg_tick_us: AtomicU64,
    self_rss_bytes: AtomicU64,
    /// Whole-machine CPU percentage scaled by 100 (e.g. ``23`` = 0.23%).
    self_cpu_x100: AtomicU64,
    /// Monotonic milliseconds since ``started`` plus 1 when the last tick
    /// finished (0 before any tick completes).
    last_tick_mono_ms_plus_one: AtomicU64,
}

impl Default for SamplerStats {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            last_tick_us: AtomicU64::new(0),
            avg_tick_us: AtomicU64::new(0),
            self_rss_bytes: AtomicU64::new(0),
            self_cpu_x100: AtomicU64::new(0),
            last_tick_mono_ms_plus_one: AtomicU64::new(0),
        }
    }
}

impl SamplerStats {
    fn now_mono_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    fn record_tick(&self, elapsed: Duration, is_seed: bool) {
        let us = elapsed.as_micros().min(u64::MAX as u128) as u64;
        self.last_tick_us.store(us, Ordering::Release);
        self.last_tick_mono_ms_plus_one
            .store(self.now_mono_ms().saturating_add(1), Ordering::Release);
        if is_seed {
            return;
        }
        let prev = self.avg_tick_us.load(Ordering::Acquire);
        let next = if prev == 0 {
            us
        } else {
            // EMA with alpha = 0.2 (4/5 previous + 1/5 current).
            prev.saturating_mul(4).saturating_add(us) / 5
        };
        self.avg_tick_us.store(next, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn record_tick_for_test(&self, elapsed: Duration) {
        self.record_tick(elapsed, false);
    }

    /// Whether at least one sampler tick has completed and the newest tick is
    /// fresher than ``max(15 s, 5 * interval)``. Used by ``GET /healthz`` and
    /// Linux ``systemd`` watchdog pings.
    pub fn is_healthy(&self, interval: Duration) -> bool {
        self.is_healthy_at(self.now_mono_ms(), interval)
    }

    fn is_healthy_at(&self, now_ms: u64, interval: Duration) -> bool {
        let last = self.last_tick_mono_ms_plus_one.load(Ordering::Acquire);
        if last == 0 {
            return false;
        }
        let age_ms = now_ms.saturating_sub(last - 1);
        let threshold_ms = interval
            .as_millis()
            .saturating_mul(5)
            .max(15_000)
            .min(u64::MAX as u128) as u64;
        age_ms <= threshold_ms
    }

    fn record_self(&self, rss_bytes: u64, cpu_percent: f64) {
        self.self_rss_bytes.store(rss_bytes, Ordering::Release);
        let clamped = if cpu_percent.is_finite() {
            cpu_percent.clamp(0.0, 100.0)
        } else {
            0.0
        };
        self.self_cpu_x100
            .store((clamped * 100.0).round() as u64, Ordering::Release);
    }

    /// Returns Vigil's latest sampler tick duration and process footprint.
    pub fn snapshot(&self) -> Footprint {
        let last_us = self.last_tick_us.load(Ordering::Acquire);
        let avg_us = self.avg_tick_us.load(Ordering::Acquire);
        let effective_avg_us = if avg_us == 0 { last_us } else { avg_us };
        let rss_bytes = self.self_rss_bytes.load(Ordering::Acquire);
        let cpu_x100 = self.self_cpu_x100.load(Ordering::Acquire);
        Footprint {
            last_tick_ms: metrics::round1(last_us as f64 / 1000.0),
            avg_tick_ms: metrics::round1(effective_avg_us as f64 / 1000.0),
            rss_mib: metrics::round1(rss_bytes as f64 / (1024.0 * 1024.0)),
            cpu_percent: metrics::round2(cpu_x100 as f64 / 100.0),
        }
    }
}

impl SamplerState {
    fn new() -> anyhow::Result<Self> {
        let sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::everything())
                .with_memory(MemoryRefreshKind::everything())
                .with_processes(metrics::process::refresh_kind()),
        )?;
        // Disks and networks start as empty lists: the first ``refresh``
        // below lists them and reads them (the disks by its tick-0
        // re-scan).
        let disks = Disks::new()?;
        let networks = Networks::new()?;
        let users = Users::new()?;
        let sensors = Sensors::new();
        let cores = sys.cpus().len() as u32;
        let physical_cores = System::physical_core_count()
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0);
        let cpu_name = metrics::cpu::model(&sys);
        let cgroup_mem = metrics::cgroup::CgroupMem::detect(sys.total_memory());
        Ok(Self {
            sys,
            disks,
            networks,
            sensors,
            gpu: metrics::gpu::Reader::start(),
            users,
            cores,
            physical_cores,
            cpu_name,
            modules: metrics::smbios::modules(),
            cgroup_mem,
            disk_io_prev: None,
            physical_drives: PhysicalDrives::default(),
            volume_io_prev: VolumeIoPrev::default(),
            net_io_prev: None,
            tick: 0,
            process_scan_deferred: false,
            last_near_threshold: false,
            cached_processes: Vec::new(),
            cached_processes_metric: String::from("rss"),
            cached_processes_by_cpu: Vec::new(),
            cached_processes_by_gpu: Vec::new(),
            cached_pressure: None,
            cached_battery: None,
            cached_disk_temps: HashMap::new(),
            cached_linux_speeds: HashMap::new(),
            prev_self_cpu: None,
        })
    }

    fn record_self_footprint(&mut self, stats: &SamplerStats) {
        if let Some(me) = self.sys.process(Pid::from_u32(std::process::id())) {
            let rss = me.memory();
            let now = std::time::Instant::now();
            let cpu_ms = me.accumulated_cpu_time();
            let cpu_pct = if let Some((prev_at, prev_ms)) = self.prev_self_cpu {
                let elapsed_ms = now.duration_since(prev_at).as_secs_f64() * 1000.0;
                let delta_ms = cpu_ms.saturating_sub(prev_ms) as f64;
                let denom = elapsed_ms * self.cores.max(1) as f64;
                if denom > 0.0 {
                    (delta_ms / denom * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            self.prev_self_cpu = Some((now, cpu_ms));
            stats.record_self(rss, cpu_pct);
        }
    }

    fn run_full_process_scan(&mut self, stats: &SamplerStats) {
        self.users.refresh();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            metrics::process::refresh_kind(),
        );
        // Which process is using the graphics card, where that is
        // known: as it was at the card's newest reading (Windows) or from
        // DRM ``fdinfo`` / NVML on this slow process-scan tick (Linux).
        #[cfg(any(windows, target_os = "linux"))]
        let gpu = {
            #[cfg(target_os = "linux")]
            let pids: Vec<u32> = self
                .sys
                .processes()
                .iter()
                .filter_map(|(pid, proc_)| proc_.thread_kind().is_none().then_some(pid.as_u32()))
                .collect();
            #[cfg(windows)]
            let pids: [u32; 0] = [];
            self.gpu.by_process(&pids)
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        let gpu = None;
        self.cached_processes = metrics::process::collect_top(&self.sys, &self.users, &gpu);
        self.cached_processes_metric =
            metrics::process::process_metric_label(&self.sys).to_string();
        self.cached_processes_by_cpu =
            metrics::process::collect_top_cpu(&self.sys, &self.users, &gpu);
        self.cached_processes_by_gpu =
            metrics::process::collect_top_gpu(&self.sys, &self.users, &gpu);
        self.process_scan_deferred = false;
        // Read Vigil's own footprint from the process table that was
        // already refreshed above — zero extra syscalls.
        self.record_self_footprint(stats);
    }

    fn refresh(
        &mut self,
        stats: &SamplerStats,
        demand: &SamplerDemand,
        usage_thresholds: UsageThresholds,
        temp_thresholds: TempThresholds,
    ) -> Snapshot {
        let started = std::time::Instant::now();
        let is_seed = self.tick == 0;
        // Cheap, every tick. CPU usage is the change in cumulative
        // counters between two refreshes, so it covers the tick just gone
        // (``ws_push_interval``); memory is a point reading. The network
        // rates (rx/tx bytes/sec) and disk_io are counter deltas too.
        //
        // ``refresh_cpu_usage`` reads only ``/proc/stat`` (~50 µs); the
        // full ``refresh_cpu_all`` would also touch per-CPU frequency
        // files for every core (~2 ms on a 16-core box). Frequency is a
        // slow-moving display value, so we refresh it on the same slow
        // tick as processes below.
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        // ``true`` drops interfaces that went away; new ones (VPN up, USB
        // NIC plugged in) are picked up by the same call.
        self.networks.refresh(true);
        self.sensors.refresh();

        let live_cpu_pct = f64::from(self.sys.global_cpu_usage());
        let cgroup_override = self
            .cgroup_mem
            .as_ref()
            .and_then(metrics::cgroup::CgroupMem::read);
        let (live_mem_total, live_mem_avail) = cgroup_override
            .unwrap_or_else(|| (self.sys.total_memory(), self.sys.available_memory()));
        let live_mem_pct = if live_mem_total > 0 {
            let used = live_mem_total.saturating_sub(live_mem_avail);
            used as f64 / live_mem_total as f64 * 100.0
        } else {
            0.0
        };
        let near_now = self.last_near_threshold
            || live_cpu_pct >= (usage_thresholds.cpu.warning - 10.0).max(0.0)
            || live_mem_pct >= (usage_thresholds.memory.warning - 10.0).max(0.0);
        let active_demand = demand.is_active() || near_now;

        // Slow, every-Nth-tick: process scan dominates the per-tick CPU
        // budget. While viewers are active (or metrics approach alert
        // thresholds), scan every 5 ticks; when completely idle in the
        // background, stretch full process scans to every 30 ticks while
        // still updating Vigil's own PID footprint and waking immediately
        // when a viewer arrives.
        if self.tick.is_multiple_of(PROCESS_SCAN_EVERY) {
            self.sys.refresh_cpu_frequency();
            self.cached_pressure = metrics::pressure::collect();
            self.cached_linux_speeds = metrics::net::read_linux_speeds(&self.networks);

            let run_full =
                is_seed || active_demand || self.tick.is_multiple_of(DORMANT_PROCESS_SCAN_EVERY);
            if run_full {
                self.run_full_process_scan(stats);
            } else {
                self.process_scan_deferred = true;
                let own_pid = Pid::from_u32(std::process::id());
                self.sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[own_pid]),
                    false,
                    ProcessRefreshKind::nothing().with_memory().with_cpu(),
                );
                self.record_self_footprint(stats);
            }
        } else if self.process_scan_deferred && active_demand {
            self.run_full_process_scan(stats);
        }

        if self.tick.is_multiple_of(BATTERY_REFRESH_EVERY) {
            self.cached_battery = metrics::battery::collect();
        }

        // Slow, every-Mth-tick: re-scan the mount table and Windows physical
        // drive slots to catch new mounts/unmounts. Per-disk usage is read
        // per-tick by ``metrics::disk`` itself (statvfs / GetDiskFreeSpaceExW),
        // so sysinfo's stored usage is only a fallback and its storage read
        // rides along with the re-scan.
        if self.tick.is_multiple_of(DISK_LIST_REFRESH_EVERY) {
            self.disks
                .refresh_specifics(true, DiskRefreshKind::nothing().with_storage());
            self.physical_drives.refresh();
        }

        // Very slow tier: read drive/NVMe temperatures after the mount list
        // is populated (tick 0 and every 30 ticks thereafter).
        if self.tick.is_multiple_of(DISK_TEMP_REFRESH_EVERY) {
            self.cached_disk_temps = metrics::disk::collect_temps(&self.disks);
        }

        self.tick = self.tick.wrapping_add(1);

        let cpu = metrics::cpu::collect(
            &self.sys,
            &self.sensors,
            self.cores,
            self.physical_cores,
            &self.cpu_name,
        );
        let gpus = self.gpu.read_all();
        let gpu = gpus.first().cloned();
        let mem = metrics::mem::collect(&self.sys, &self.modules, cgroup_override);
        self.last_near_threshold = cpu.usage >= (usage_thresholds.cpu.warning - 10.0).max(0.0)
            || (cpu.temp > 0.0 && cpu.temp >= (temp_thresholds.cpu.warning - 5.0).max(0.0))
            || mem.percent >= (usage_thresholds.memory.warning - 10.0).max(0.0)
            || gpus.iter().any(|g| {
                g.usage >= (usage_thresholds.gpu.warning - 10.0).max(0.0)
                    || (g.temp > 0.0 && g.temp >= (temp_thresholds.gpu.warning - 5.0).max(0.0))
            });
        let disk_root = metrics::disk::collect_root(&self.disks);
        let all_disks = metrics::disk::collect_all(
            &self.disks,
            &mut self.volume_io_prev,
            &self.cached_disk_temps,
        );
        let disk_io = metrics::disk::collect_io(&mut self.disk_io_prev, &mut self.physical_drives);
        let net_table = metrics::net::inspect_interfaces();
        let net_rates =
            metrics::net::collect_rates(&self.networks, &net_table, &mut self.net_io_prev);
        let plat = metrics::platform::collect();
        let user = metrics::platform::user();
        let interfaces = metrics::net::interface_names(&self.networks, &net_table);
        let (network_stats, network_interfaces) = metrics::net::statistics_and_live(
            &self.networks,
            &net_table,
            &net_rates,
            &self.cached_linux_speeds,
        );

        let snapshot = Snapshot {
            cpu,
            gpu,
            gpus,
            mem,
            disk: disk_root,
            disks: all_disks,
            disk_io,
            network: net_rates.total,
            network_interfaces,
            pressure: self.cached_pressure,
            battery: self.cached_battery.clone(),
            user,
            uptime: plat.uptime.clone(),
            platform: plat,
            processes: self.cached_processes.clone(),
            processes_metric: self.cached_processes_metric.clone(),
            processes_by_cpu: self.cached_processes_by_cpu.clone(),
            processes_by_gpu: self.cached_processes_by_gpu.clone(),
            interfaces,
            network_stats,
            usage_thresholds,
            temp_thresholds,
        };
        stats.record_tick(started.elapsed(), is_seed);
        snapshot
    }
}

struct VersionedSnapshot {
    generation: u64,
    snapshot: Arc<Snapshot>,
}

struct CachedSlot {
    generation: u64,
    bytes: Bytes,
}

/// Lazily serialised snapshot cache — one slot per wire-format projection.
///
/// Each sampler tick stores a new ``Arc<Snapshot>`` with a monotonically
/// increasing generation number without running ``serde_json``. The first
/// HTTP or WebSocket reader for a given projection in that generation
/// serialises it once and caches the ``Bytes`` buffer; every subsequent reader
/// in the same generation gets a lock-free refcount bump. When no remote
/// dashboards are connected, zero JSON serialisation happens per tick.
pub struct CachedJson {
    latest: ArcSwap<VersionedSnapshot>,
    next_gen: AtomicU64,
    http_system: ArcSwap<CachedSlot>,
    ws_system: ArcSwap<CachedSlot>,
    network: ArcSwap<CachedSlot>,
}

impl Default for CachedJson {
    fn default() -> Self {
        Self::new()
    }
}

impl CachedJson {
    pub fn new() -> Self {
        Self {
            latest: ArcSwap::from_pointee(VersionedSnapshot {
                generation: 0,
                snapshot: Arc::new(Snapshot::default()),
            }),
            next_gen: AtomicU64::new(1),
            http_system: ArcSwap::from_pointee(CachedSlot {
                generation: 0,
                bytes: Bytes::from_static(b"{}"),
            }),
            ws_system: ArcSwap::from_pointee(CachedSlot {
                generation: 0,
                bytes: Bytes::from_static(b"{}"),
            }),
            network: ArcSwap::from_pointee(CachedSlot {
                generation: 0,
                bytes: Bytes::from_static(br#"{"interfaces":[],"statistics":{}}"#),
            }),
        }
    }

    fn publish(&self, snapshot: Arc<Snapshot>) {
        let generation = self.next_gen.fetch_add(1, Ordering::AcqRel);
        self.latest.store(Arc::new(VersionedSnapshot {
            generation,
            snapshot,
        }));
    }

    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, snapshot: Arc<Snapshot>) {
        self.publish(snapshot);
    }

    fn cached(
        &self,
        slot: &ArcSwap<CachedSlot>,
        encode: impl FnOnce(&Snapshot) -> serde_json::Result<Vec<u8>>,
    ) -> (u64, Bytes) {
        let current = self.latest.load();
        let cached = slot.load();
        if cached.generation == current.generation {
            return (cached.generation, cached.bytes.clone());
        }
        match encode(&current.snapshot) {
            Ok(buf) => {
                let bytes = Bytes::from(buf);
                let fresh = Arc::new(CachedSlot {
                    generation: current.generation,
                    bytes: bytes.clone(),
                });
                slot.rcu(|prev| {
                    if prev.generation >= current.generation {
                        Arc::clone(prev)
                    } else {
                        Arc::clone(&fresh)
                    }
                });
                (current.generation, bytes)
            }
            Err(e) => {
                tracing::warn!("failed to serialise snapshot: {e}");
                (cached.generation, cached.bytes.clone())
            }
        }
    }

    /// Latest immutable ``Snapshot`` published by the sampler, lock-free.
    pub fn latest_snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.latest.load().snapshot)
    }

    /// Current snapshot generation number (0 before the first publish), used
    /// for cheap ``ETag`` validation before serialising JSON.
    pub fn generation(&self) -> u64 {
        self.latest.load().generation
    }

    /// Cached JSON payload for ``GET /system``, serialised lazily per tick.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn http_system(&self) -> Bytes {
        self.http_system_versioned().1
    }

    /// Cached ``(generation, Bytes)`` for ``GET /system`` with ``ETag`` support.
    pub fn http_system_versioned(&self) -> (u64, Bytes) {
        self.cached(&self.http_system, |s| serde_json::to_vec(&s.http_view()))
    }

    /// Cached JSON frame for ``WS /connect``, serialised lazily per tick.
    pub fn ws_system(&self) -> Bytes {
        self.cached(&self.ws_system, |s| serde_json::to_vec(&s.ws_view()))
            .1
    }

    /// Cached JSON payload for ``GET /network``, serialised lazily per tick.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn network(&self) -> Bytes {
        self.network_versioned().1
    }

    /// Cached ``(generation, Bytes)`` for ``GET /network`` with ``ETag`` support.
    pub fn network_versioned(&self) -> (u64, Bytes) {
        self.cached(&self.network, |s| serde_json::to_vec(&s.network_view()))
    }
}

/// The tick period for a ``ws_push_interval`` setting: at least 100 ms,
/// at most a day, and 100 ms for anything that isn't a number.
fn tick_interval(secs: f64) -> Duration {
    let secs = if secs.is_nan() { 0.1 } else { secs };
    Duration::from_secs_f64(secs.clamp(0.1, 86_400.0))
}

/// When the tick loop next takes a reading. Like a plain
/// ``tokio::time::interval`` it keeps a steady cadence (the tick's own
/// refresh time doesn't add to the period), and a stalled tick (machine
/// suspended, heavy load) resumes the cadence rather than firing a burst
/// to catch up. A new period from ``Sampler::set_interval`` applies from
/// the next tick (see ``next_tick``).
struct Clock {
    period: watch::Receiver<Duration>,
    ticker: Interval,
    /// When the last tick came (at first, when the clock started).
    last: Instant,
}

impl Clock {
    fn new(mut period: watch::Receiver<Duration>) -> Self {
        let every = *period.borrow_and_update();
        let now = Instant::now();
        Self {
            period,
            ticker: ticker(now + every, every),
            last: now,
        }
    }

    /// Waits for the next tick, taking on a new period on the way.
    /// ``false`` once the ``Sampler`` is gone.
    async fn tick(&mut self) -> bool {
        loop {
            tokio::select! {
                biased;
                changed = self.period.changed() => {
                    if changed.is_err() {
                        return false;
                    }
                    let every = *self.period.borrow_and_update();
                    self.ticker = ticker(next_tick(self.last, every, Instant::now()), every);
                }
                _ = self.ticker.tick() => {
                    self.last = Instant::now();
                    return true;
                }
            }
        }
    }
}

/// When the first tick at a new period ``every`` comes: one period after
/// the ``last`` tick, or at once if that time has already passed. Never a
/// long wait for the old period to run out, and never a burst of the
/// ticks a shorter period would have had.
fn next_tick(last: Instant, every: Duration, now: Instant) -> Instant {
    (last + every).max(now)
}

/// A tick every ``every``, the first at ``first``. ``Delay`` is what
/// keeps a stalled tick from turning into a burst.
fn ticker(first: Instant, every: Duration) -> Interval {
    let mut ticker = tokio::time::interval_at(first, every);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker
}

pub struct Sampler {
    /// The tick period. The running loop watches it, so a change applies
    /// to the loop as it is.
    period: watch::Sender<Duration>,
    usage_thresholds: watch::Sender<UsageThresholds>,
    temp_thresholds: watch::Sender<TempThresholds>,
    json: Arc<CachedJson>,
    history: Arc<HistoryStore>,
    alerts: Arc<AlertEngine>,
    stats: Arc<SamplerStats>,
    demand: Arc<SamplerDemand>,
    /// The newest readings as they were taken, for the compact window,
    /// which shows them without a trip through JSON. Also how it hears
    /// that there are new ones.
    readings: watch::Sender<Arc<Snapshot>>,
    stop: Arc<Notify>,
    handle: Option<JoinHandle<()>>,
}

impl Sampler {
    pub fn new(
        interval_secs: f64,
        usage_thresholds: UsageThresholds,
        temp_thresholds: TempThresholds,
        alert_settings: AlertSettings,
    ) -> Self {
        Self {
            period: watch::Sender::new(tick_interval(interval_secs)),
            usage_thresholds: watch::Sender::new(usage_thresholds),
            temp_thresholds: watch::Sender::new(temp_thresholds),
            json: Arc::new(CachedJson::new()),
            history: Arc::new(HistoryStore::default()),
            alerts: Arc::new(AlertEngine::new(
                usage_thresholds,
                temp_thresholds,
                alert_settings,
            )),
            stats: Arc::new(SamplerStats::default()),
            demand: Arc::new(SamplerDemand::new()),
            readings: watch::Sender::new(Arc::new(Snapshot {
                usage_thresholds,
                temp_thresholds,
                ..Snapshot::default()
            })),
            stop: Arc::new(Notify::new()),
            handle: None,
        }
    }

    pub fn interval(&self) -> Duration {
        *self.period.borrow()
    }

    pub fn json(&self) -> Arc<CachedJson> {
        self.json.clone()
    }

    /// Shared in-memory history ring buffer populated on each post-seed tick.
    pub fn history(&self) -> Arc<HistoryStore> {
        self.history.clone()
    }

    /// Shared sustained-breach alert engine and in-memory incident ring.
    pub fn alerts(&self) -> Arc<AlertEngine> {
        self.alerts.clone()
    }

    /// Shared self-footprint telemetry updated by the sampler.
    pub fn stats(&self) -> Arc<SamplerStats> {
        self.stats.clone()
    }

    /// Shared viewer demand tracker for dormant process-scan throttling.
    pub fn demand(&self) -> Arc<SamplerDemand> {
        self.demand.clone()
    }

    /// The newest readings, and word of each new set.
    #[cfg(windows)]
    pub fn readings(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.readings.subscribe()
    }

    /// Start the sampling loop. Fails only if sysinfo can't initialise at
    /// all on this platform, which leaves nothing to serve.
    pub fn start(&mut self) -> anyhow::Result<()> {
        if self.handle.is_some() {
            return Ok(());
        }

        let period = self.period.subscribe();
        let usage_thresholds = self.usage_thresholds.clone();
        let temp_thresholds = self.temp_thresholds.clone();
        let json = self.json.clone();
        let history = self.history.clone();
        let alerts = self.alerts.clone();
        let stats = self.stats.clone();
        let demand = self.demand.clone();
        let readings = self.readings.clone();
        let stop = self.stop.clone();
        let publish_usage = usage_thresholds.clone();
        let publish_temp = temp_thresholds.clone();
        let publish = move |mut snapshot: Snapshot, record_history: bool| {
            snapshot.usage_thresholds = *publish_usage.borrow();
            snapshot.temp_thresholds = *publish_temp.borrow();
            let shared = Arc::new(snapshot);
            json.publish(shared.clone());
            if record_history {
                history.record(&shared);
                alerts.evaluate_and_dispatch(&shared);
            }
            readings.send_replace(shared);
        };

        // Seed once synchronously, so the first client to connect gets a
        // full payload rather than the placeholder ``{}``. Its rates
        // (``network``, ``disk_io``, ``disks[].io``) are still zero: a rate
        // needs an earlier reading, which the first tick has, so the seed
        // is excluded from the history ring buffer.
        let mut state = Box::new(SamplerState::new()?);
        let init_usage = *usage_thresholds.borrow();
        let init_temp = *temp_thresholds.borrow();
        publish(state.refresh(&stats, &demand, init_usage, init_temp), false);

        let handle = tokio::spawn(async move {
            let mut clock = Clock::new(period);
            let mut state = Some(state);
            loop {
                tokio::select! {
                    _ = stop.notified() => break,
                    ticked = clock.tick() => {
                        if !ticked {
                            break;
                        }
                    }
                }
                let kept = state.take();
                let tick_stats = stats.clone();
                let tick_demand = demand.clone();
                let tick_usage = *usage_thresholds.borrow();
                let tick_temp = *temp_thresholds.borrow();
                // Heavy refresh runs on the blocking pool — sysinfo touches
                // /proc (or the Win32 process/perf APIs) and we don't want
                // the runtime thread stalled for 5-10ms each tick. So does
                // building a new state when there is none (the last tick
                // failed): a full process scan, the firmware table and new
                // reader threads.
                let join = tokio::task::spawn_blocking(
                    move || -> anyhow::Result<(Snapshot, Box<SamplerState>)> {
                        let mut s = match kept {
                            Some(s) => s,
                            None => Box::new(SamplerState::new()?),
                        };
                        let snap = s.refresh(&tick_stats, &tick_demand, tick_usage, tick_temp);
                        Ok((snap, s))
                    },
                )
                .await;
                match join {
                    Ok(Ok((snapshot, returned))) => {
                        state = Some(returned);
                        publish(snapshot, true);
                    }
                    // Still no state; the next tick tries again.
                    Ok(Err(e)) => tracing::warn!("sampler state rebuild failed: {e}"),
                    Err(e) => {
                        // The sampler must never die on a transient error;
                        // the state is rebuilt on the next tick. Previous
                        // snapshot stays in place until then.
                        tracing::warn!("sampler tick failed, rebuilding state: {e}");
                    }
                }
            }
        });

        self.handle = Some(handle);
        Ok(())
    }

    /// Changes the tick rate, whether the loop is running or not. A
    /// running loop keeps its state, so its rates carry on from the last
    /// reading and the process scan and disk re-scan keep their cadence:
    /// nothing is rebuilt, re-read or published on the spot. The next tick
    /// comes one new period after the last one, or at once if that time
    /// has already passed.
    pub fn set_interval(&mut self, interval_secs: f64) {
        let interval = tick_interval(interval_secs);
        self.period.send_if_modified(|period| {
            let changed = *period != interval;
            *period = interval;
            changed
        });
    }

    /// Changes the usage bands, temperature bands, and alert settings live.
    pub fn set_alert_config(
        &mut self,
        usage: UsageThresholds,
        temp: TempThresholds,
        alerts: AlertSettings,
    ) {
        self.usage_thresholds.send_replace(usage);
        self.temp_thresholds.send_replace(temp);
        self.alerts.configure(usage, temp, alerts);
    }

    pub fn stop(&mut self) {
        self.stop.notify_waiters();
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::watch;
    use tokio::time::{Instant, timeout};

    use crate::config::{AlertSettings, TempThresholds, UsageThresholds};

    use super::{CachedJson, Clock, Sampler, SamplerStats, next_tick, tick_interval};
    use crate::snapshot::{Cpu, Snapshot};

    /// Far longer than any of these should take, so only a hang fails.
    const PATIENCE: Duration = Duration::from_secs(30);

    #[test]
    fn the_tick_is_held_to_its_range() {
        assert_eq!(tick_interval(1.0), Duration::from_secs(1));
        assert_eq!(tick_interval(2.5), Duration::from_millis(2500));
        assert_eq!(tick_interval(0.01), Duration::from_millis(100));
        assert_eq!(tick_interval(-5.0), Duration::from_millis(100));
        assert_eq!(tick_interval(f64::NAN), Duration::from_millis(100));
        assert_eq!(tick_interval(f64::NEG_INFINITY), Duration::from_millis(100));
        assert_eq!(tick_interval(1e12), Duration::from_secs(86_400));
        assert_eq!(tick_interval(f64::INFINITY), Duration::from_secs(86_400));
    }

    #[test]
    fn a_new_period_counts_from_the_last_tick() {
        let last = Instant::now();
        let second = Duration::from_secs(1);
        // Not due yet: one new period after the last tick.
        assert_eq!(
            next_tick(last, 5 * second, last + second),
            last + 5 * second
        );
        // Overdue: at once, rather than the ticks that were missed.
        assert_eq!(
            next_tick(last, second, last + 10 * second),
            last + 10 * second
        );
    }

    #[tokio::test]
    async fn a_shorter_period_does_not_wait_for_the_old_one() {
        let (period, rx) = watch::channel(Duration::from_secs(3600));
        let mut clock = Clock::new(rx);
        period.send_replace(Duration::from_millis(100));
        // Not an hour away: the new period, from when the clock started.
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        let first = Instant::now();
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        assert!(first.elapsed() >= Duration::from_millis(80));
    }

    #[tokio::test]
    async fn an_overdue_tick_comes_once_and_not_as_a_burst() {
        let (period, rx) = watch::channel(Duration::from_secs(3600));
        let mut clock = Clock::new(rx);
        tokio::time::sleep(Duration::from_millis(400)).await;
        // Four of these periods have gone by since the clock started.
        period.send_replace(Duration::from_millis(100));
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        // The one after it is a whole period later.
        let first = Instant::now();
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        assert!(first.elapsed() >= Duration::from_millis(80));
    }

    #[tokio::test]
    async fn a_longer_period_counts_from_the_last_tick() {
        let (period, rx) = watch::channel(Duration::from_millis(50));
        let mut clock = Clock::new(rx);
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        let last = Instant::now();
        period.send_replace(Duration::from_millis(400));
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(true)));
        assert!(last.elapsed() >= Duration::from_millis(350));
    }

    #[tokio::test]
    async fn the_clock_stops_with_its_sampler() {
        let (period, rx) = watch::channel(Duration::from_secs(3600));
        let mut clock = Clock::new(rx);
        drop(period);
        assert!(matches!(timeout(PATIENCE, clock.tick()).await, Ok(false)));
    }

    #[test]
    fn only_a_real_change_is_passed_on() {
        let mut sampler = Sampler::new(
            1.0,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let mut period = sampler.period.subscribe();
        sampler.set_interval(1.0);
        assert!(!period.has_changed().unwrap());
        sampler.set_interval(0.0001);
        assert!(period.has_changed().unwrap());
        assert_eq!(*period.borrow_and_update(), Duration::from_millis(100));
        // The same tick, once held to its range.
        sampler.set_interval(0.05);
        assert!(!period.has_changed().unwrap());
        assert_eq!(sampler.interval(), Duration::from_millis(100));
    }

    /// The real sampler, reading this machine.
    #[tokio::test]
    async fn a_rate_set_while_stopped_is_the_one_it_starts_at() {
        let mut sampler = Sampler::new(
            3600.0,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        sampler.set_interval(0.1);
        assert_eq!(sampler.interval(), Duration::from_millis(100));
        let mut readings = sampler.readings.subscribe();
        sampler.start().unwrap();
        // The seed, then a tick well within the hour it was made with.
        readings.borrow_and_update();
        assert!(matches!(
            timeout(PATIENCE, readings.changed()).await,
            Ok(Ok(()))
        ));
        sampler.stop();
    }

    #[tokio::test]
    async fn threshold_changes_show_in_the_next_snapshot_and_both_system_payloads() {
        let mut thresholds = UsageThresholds::default();
        thresholds.cpu.warning = 75.5;
        let mut sampler = Sampler::new(0.1, thresholds, Default::default(), Default::default());
        let mut readings = sampler.readings.subscribe();
        sampler.start().unwrap();
        assert_eq!(readings.borrow_and_update().usage_thresholds, thresholds);

        thresholds.disk.critical = 93.0;
        sampler.set_alert_config(thresholds, Default::default(), Default::default());
        assert!(matches!(
            timeout(PATIENCE, readings.changed()).await,
            Ok(Ok(()))
        ));
        assert_eq!(readings.borrow().usage_thresholds, thresholds);
        let expected = serde_json::to_value(thresholds).unwrap();
        for bytes in [sampler.json.http_system(), sampler.json.ws_system()] {
            let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(payload["usage_thresholds"], expected);
        }
        assert!(!sampler.history().tail(10).ts_ms.is_empty());
        assert!(sampler.stats().snapshot().rss_mib > 0.0);
        sampler.stop();
    }

    #[test]
    fn lazy_json_cache_serialises_only_on_demand_and_reuses_same_generation() {
        let cache = CachedJson::new();
        assert_eq!(&cache.http_system()[..], b"{}");
        assert_eq!(&cache.ws_system()[..], b"{}");
        assert_eq!(
            &cache.network()[..],
            br#"{"interfaces":[],"statistics":{}}"#
        );

        let snap1 = Arc::new(Snapshot {
            cpu: Cpu {
                usage: 42.5,
                ..Cpu::default()
            },
            ..Snapshot::default()
        });
        cache.publish(snap1);
        // Publishing alone leaves every slot on generation 0 until read.
        assert_eq!(cache.http_system.load().generation, 0);
        assert_eq!(cache.ws_system.load().generation, 0);
        assert_eq!(cache.network.load().generation, 0);

        // Reading ws_system populates only ws_system and hands out shared Bytes.
        let first_ws = cache.ws_system();
        let second_ws = cache.ws_system();
        assert_eq!(first_ws.as_ptr(), second_ws.as_ptr());
        assert_eq!(cache.ws_system.load().generation, 1);
        assert_eq!(cache.http_system.load().generation, 0);
        assert_eq!(cache.network.load().generation, 0);
        let parsed: serde_json::Value = serde_json::from_slice(&first_ws).unwrap();
        assert_eq!(parsed["cpu"]["usage"], 42.5);

        // Next generation invalidates the cached slot cleanly.
        let snap2 = Arc::new(Snapshot {
            cpu: Cpu {
                usage: 88.0,
                ..Cpu::default()
            },
            ..Snapshot::default()
        });
        cache.publish(snap2);
        let third_ws = cache.ws_system();
        assert_ne!(first_ws.as_ptr(), third_ws.as_ptr());
        let parsed: serde_json::Value = serde_json::from_slice(&third_ws).unwrap();
        assert_eq!(parsed["cpu"]["usage"], 88.0);
    }

    #[test]
    fn sampler_stats_tracks_ema_and_self_footprint() {
        let stats = SamplerStats::default();
        // Seed tick sets last_tick_ms without biasing steady-state EMA.
        stats.record_tick(Duration::from_millis(20), true);
        let after_seed = stats.snapshot();
        assert_eq!(after_seed.last_tick_ms, 20.0);
        assert_eq!(after_seed.avg_tick_ms, 20.0);

        // First real tick initialises the steady-state EMA directly.
        stats.record_tick(Duration::from_millis(2), false);
        assert_eq!(stats.snapshot().avg_tick_ms, 2.0);
        // Second real tick smooths at alpha = 0.2: (2*4 + 7)/5 = 3.0 ms.
        stats.record_tick(Duration::from_millis(7), false);
        assert_eq!(stats.snapshot().last_tick_ms, 7.0);
        assert_eq!(stats.snapshot().avg_tick_ms, 3.0);

        stats.record_self(16 * 1024 * 1024, 0.234);
        let fp = stats.snapshot();
        assert_eq!(fp.rss_mib, 16.0);
        assert_eq!(fp.cpu_percent, 0.23);
    }

    #[test]
    fn sampler_stats_health_tracks_freshness_and_staleness() {
        let stats = SamplerStats::default();
        // Unhealthy until at least one tick has completed.
        assert!(!stats.is_healthy(Duration::from_secs(1)));

        stats.record_tick(Duration::from_millis(2), false);
        let now = stats.now_mono_ms();
        // Fresh within 15 s floor (for 1 s tick interval).
        assert!(stats.is_healthy_at(now + 10_000, Duration::from_secs(1)));
        assert!(!stats.is_healthy_at(now + 20_000, Duration::from_secs(1)));

        // Scales to 5 * interval when interval > 3 s (e.g. 10 s -> 50 s window).
        assert!(stats.is_healthy_at(now + 45_000, Duration::from_secs(10)));
        assert!(!stats.is_healthy_at(now + 55_000, Duration::from_secs(10)));
    }

    /// The real sampler, reading this machine.
    #[tokio::test]
    async fn a_new_rate_retimes_the_running_loop_without_starting_it_again() {
        let mut sampler = Sampler::new(
            3600.0,
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let mut readings = sampler.readings.subscribe();
        sampler.start().unwrap();
        let seed = readings.borrow_and_update().clone();
        // Let the loop get going, and settle in for its hour.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!readings.has_changed().unwrap());
        sampler.set_interval(0.1);
        // Nothing is rebuilt, so nothing new is published on the spot.
        assert!(!readings.has_changed().unwrap());
        assert!(Arc::ptr_eq(&seed, &readings.borrow()));
        // And the next tick comes at the new rate, not an hour after the
        // seed.
        assert!(matches!(
            timeout(PATIENCE, readings.changed()).await,
            Ok(Ok(()))
        ));
        sampler.stop();
    }

    #[test]
    fn sampler_demand_transitions_between_active_and_dormant() {
        use super::{ACTIVE_HTTP_WINDOW_MS, SamplerDemand};

        let demand = SamplerDemand::new();
        // Startup grace keeps demand active initially.
        assert!(demand.is_active_at(0));
        assert!(demand.is_active_at(ACTIVE_HTTP_WINDOW_MS - 1));
        // Past grace with no viewers -> dormant.
        assert!(!demand.is_active_at(ACTIVE_HTTP_WINDOW_MS + 1));

        // WebSocket viewer activates demand and safely clamps underflow on leave.
        demand.ws_enter();
        assert!(demand.is_active_at(ACTIVE_HTTP_WINDOW_MS + 10_000));
        demand.ws_leave();
        demand.ws_leave(); // extra leave never underflows
        assert!(!demand.is_active_at(ACTIVE_HTTP_WINDOW_MS + 10_000));

        // Compact process panel activates demand while open.
        demand.set_compact_processes(true);
        assert!(demand.is_active_at(ACTIVE_HTTP_WINDOW_MS + 10_000));
        demand.set_compact_processes(false);
        assert!(!demand.is_active_at(ACTIVE_HTTP_WINDOW_MS + 10_000));

        // HTTP read activates demand for the configured window.
        demand.note_http_read();
        let now = demand.now_mono_ms();
        assert!(demand.is_active_at(now + ACTIVE_HTTP_WINDOW_MS - 1));
        assert!(!demand.is_active_at(now + ACTIVE_HTTP_WINDOW_MS + 1));
    }

    #[tokio::test]
    async fn temp_thresholds_propagate_to_published_snapshots_and_update_live() {
        let mut initial_temp = TempThresholds::default();
        initial_temp.cpu.warning = 70.0;
        initial_temp.cpu.critical = 85.0;

        let mut sampler = Sampler::new(
            0.1,
            UsageThresholds::default(),
            initial_temp,
            AlertSettings::default(),
        );
        let mut readings = sampler.readings.subscribe();
        sampler.start().unwrap();
        let seed = readings.borrow_and_update().clone();
        assert_eq!(seed.temp_thresholds.cpu.warning, 70.0);
        assert_eq!(seed.temp_thresholds.cpu.critical, 85.0);

        let mut updated_temp = initial_temp;
        updated_temp.gpu.warning = 72.0;
        updated_temp.gpu.critical = 86.0;
        sampler.set_alert_config(
            UsageThresholds::default(),
            updated_temp,
            AlertSettings::default(),
        );

        assert!(matches!(
            timeout(PATIENCE, readings.changed()).await,
            Ok(Ok(()))
        ));
        let next = readings.borrow_and_update().clone();
        assert_eq!(next.temp_thresholds.gpu.warning, 72.0);
        assert_eq!(next.temp_thresholds.gpu.critical, 86.0);
        sampler.stop();
    }
}
