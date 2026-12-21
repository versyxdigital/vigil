//! Fixed-capacity in-memory ring buffer of recent scalar telemetry.
//!
//! Kept strictly in memory (zero disk writes) so newly opened dashboards and
//! the Windows compact window hydrate their sparklines and live charts
//! immediately instead of starting blank.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::snapshot::Snapshot;

/// Default ring capacity: 15 minutes at the default 1 s tick interval.
pub const CAPACITY: usize = 900;

/// Columnar telemetry history returned by ``GET /history`` and used to seed
/// the native compact window's sparklines on open.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HistoryPoints {
    pub ts_ms: Vec<u64>,
    pub cpu: Vec<f32>,
    pub cpu_temp: Vec<Option<f32>>,
    pub gpu: Vec<Option<f32>>,
    pub gpu_temp: Vec<Option<f32>>,
    pub mem_percent: Vec<f32>,
    pub mem_used: Vec<f32>,
    pub disk_read: Vec<u64>,
    pub disk_write: Vec<u64>,
    pub disk_read_iops: Vec<u64>,
    pub disk_write_iops: Vec<u64>,
    pub rx: Vec<u64>,
    pub tx: Vec<u64>,
    /// Per-mount throughput (read + write bytes/sec), newest last.
    pub disks: BTreeMap<String, Vec<u64>>,
}

/// Wire payload for ``GET /history``.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HistoryResponse {
    /// Collector wall-clock time when the response was built, in Unix
    /// milliseconds, so remote clients can align ``ts_ms`` against clock skew.
    pub now_ms: u64,
    pub interval_ms: u64,
    pub points: HistoryPoints,
}

struct HistoryRing {
    capacity: usize,
    ts_ms: VecDeque<u64>,
    cpu: VecDeque<f32>,
    cpu_temp: VecDeque<Option<f32>>,
    gpu: VecDeque<Option<f32>>,
    gpu_temp: VecDeque<Option<f32>>,
    mem_percent: VecDeque<f32>,
    mem_used: VecDeque<f32>,
    disk_read: VecDeque<u64>,
    disk_write: VecDeque<u64>,
    disk_read_iops: VecDeque<u64>,
    disk_write_iops: VecDeque<u64>,
    rx: VecDeque<u64>,
    tx: VecDeque<u64>,
    disks: BTreeMap<String, VecDeque<u64>>,
}

impl HistoryRing {
    fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            ts_ms: VecDeque::with_capacity(capacity),
            cpu: VecDeque::with_capacity(capacity),
            cpu_temp: VecDeque::with_capacity(capacity),
            gpu: VecDeque::with_capacity(capacity),
            gpu_temp: VecDeque::with_capacity(capacity),
            mem_percent: VecDeque::with_capacity(capacity),
            mem_used: VecDeque::with_capacity(capacity),
            disk_read: VecDeque::with_capacity(capacity),
            disk_write: VecDeque::with_capacity(capacity),
            disk_read_iops: VecDeque::with_capacity(capacity),
            disk_write_iops: VecDeque::with_capacity(capacity),
            rx: VecDeque::with_capacity(capacity),
            tx: VecDeque::with_capacity(capacity),
            disks: BTreeMap::new(),
        }
    }

    fn push(&mut self, ts_ms: u64, snap: &Snapshot) {
        let cap = self.capacity;
        push_capped(&mut self.ts_ms, ts_ms, cap);
        push_capped(&mut self.cpu, finite_f32(snap.cpu.usage), cap);
        push_capped(&mut self.cpu_temp, positive_temp_f32(snap.cpu.temp), cap);
        push_capped(
            &mut self.gpu,
            snap.gpu.as_ref().map(|g| finite_f32(g.usage)),
            cap,
        );
        push_capped(
            &mut self.gpu_temp,
            snap.gpu.as_ref().and_then(|g| positive_temp_f32(g.temp)),
            cap,
        );
        push_capped(&mut self.mem_percent, finite_f32(snap.mem.percent), cap);
        push_capped(&mut self.mem_used, finite_f32(snap.mem.used), cap);
        push_capped(&mut self.disk_read, snap.disk_io.read_bytes_per_sec, cap);
        push_capped(&mut self.disk_write, snap.disk_io.write_bytes_per_sec, cap);
        push_capped(&mut self.disk_read_iops, snap.disk_io.read_iops, cap);
        push_capped(&mut self.disk_write_iops, snap.disk_io.write_iops, cap);
        push_capped(&mut self.rx, snap.network.rx_bytes_per_sec, cap);
        push_capped(&mut self.tx, snap.network.tx_bytes_per_sec, cap);

        // Keep per-mount throughput in step with ``compact/view.rs::shown_disks``
        // and ``web/src/utilities/hardware.ts::shownDisks``: skip non-finite or
        // zero-size disks, loop devices, and duplicate devices; fall back to
        // machine-wide disk I/O (including 0 B/s) whenever a single disk is
        // shown without per-volume counters.
        let mut shown: Vec<(&str, &str, Option<u64>)> = Vec::new();
        for disk in &snap.disks {
            let sized = disk.total.is_finite() && disk.total > 0.0;
            let listed = shown.iter().any(|(dev, _, _)| *dev == disk.device.as_str());
            if !sized || listed || disk.device.starts_with("/dev/loop") {
                continue;
            }
            let rate = disk
                .io
                .as_ref()
                .map(|io| io.read_bytes_per_sec.saturating_add(io.write_bytes_per_sec));
            shown.push((disk.device.as_str(), disk.mountpoint.as_str(), rate));
        }

        let single_fallback = shown.len() == 1 && shown[0].2.is_none();
        let machine_io = snap
            .disk_io
            .read_bytes_per_sec
            .saturating_add(snap.disk_io.write_bytes_per_sec);

        self.disks
            .retain(|mount, _| shown.iter().any(|(_, m, _)| *m == mount.as_str()));

        for (_, mount, rate) in shown {
            let value = match rate {
                Some(r) => r,
                None if single_fallback => machine_io,
                None => continue,
            };
            if let Some(series) = self.disks.get_mut(mount) {
                push_capped(series, value, cap);
            } else {
                let mut series = VecDeque::with_capacity(cap.min(64));
                series.push_back(value);
                self.disks.insert(mount.to_string(), series);
            }
        }
    }

    fn tail(&self, max_points: usize) -> HistoryPoints {
        let take = max_points.clamp(1, self.capacity);
        HistoryPoints {
            ts_ms: tail_vec(&self.ts_ms, take),
            cpu: tail_vec(&self.cpu, take),
            cpu_temp: tail_vec(&self.cpu_temp, take),
            gpu: tail_vec(&self.gpu, take),
            gpu_temp: tail_vec(&self.gpu_temp, take),
            mem_percent: tail_vec(&self.mem_percent, take),
            mem_used: tail_vec(&self.mem_used, take),
            disk_read: tail_vec(&self.disk_read, take),
            disk_write: tail_vec(&self.disk_write, take),
            disk_read_iops: tail_vec(&self.disk_read_iops, take),
            disk_write_iops: tail_vec(&self.disk_write_iops, take),
            rx: tail_vec(&self.rx, take),
            tx: tail_vec(&self.tx, take),
            disks: self
                .disks
                .iter()
                .map(|(mount, series)| (mount.clone(), tail_vec(series, take)))
                .collect(),
        }
    }
}

fn push_capped<T>(deque: &mut VecDeque<T>, value: T, cap: usize) {
    if deque.len() >= cap {
        deque.pop_front();
    }
    deque.push_back(value);
}

fn tail_vec<T: Copy>(deque: &VecDeque<T>, take: usize) -> Vec<T> {
    let skip = deque.len().saturating_sub(take);
    deque.iter().skip(skip).copied().collect()
}

fn finite_f32(value: f64) -> f32 {
    let cast = value as f32;
    if cast.is_finite() { cast } else { 0.0 }
}

fn positive_temp_f32(value: f64) -> Option<f32> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let cast = value as f32;
    (cast.is_finite() && cast > 0.0).then_some(cast)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// Thread-safe handle to the sampler's bounded in-memory history ring.
///
/// The inner mutex protects only short synchronous push/copy operations and is
/// never held across an ``.await`` point.
pub struct HistoryStore {
    ring: Mutex<HistoryRing>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self::with_capacity(CAPACITY)
    }
}

impl HistoryStore {
    /// Creates a store retaining at most ``capacity`` newest samples.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ring: Mutex::new(HistoryRing::new(capacity)),
        }
    }

    /// Record a freshly sampled snapshot at the current wall-clock timestamp.
    pub fn record(&self, snap: &Snapshot) {
        self.record_at(now_unix_ms(), snap);
    }

    /// Record ``snap`` under an explicit Unix-millisecond timestamp.
    pub fn record_at(&self, ts_ms: u64, snap: &Snapshot) {
        let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        ring.push(ts_ms, snap);
    }

    /// Return up to ``max_points`` newest samples (clamped to ``1..=capacity``).
    pub fn tail(&self, max_points: usize) -> HistoryPoints {
        let ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        ring.tail(max_points)
    }

    /// Build the wire payload for ``GET /history``.
    pub fn response(&self, max_points: usize, interval_ms: u64) -> HistoryResponse {
        HistoryResponse {
            now_ms: now_unix_ms(),
            interval_ms,
            points: self.tail(max_points),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CAPACITY, HistoryStore};
    use crate::snapshot::{Cpu, DiskInfo, DiskIo, Gpu, GpuMemory, Mem, Snapshot, Throughput};

    fn sample(n: u64, with_gpu: bool, mounts: &[(&str, &str, Option<u64>)]) -> Snapshot {
        Snapshot {
            cpu: Cpu {
                usage: n as f64,
                temp: if n > 0 { 40.0 + n as f64 } else { 0.0 },
                ..Cpu::default()
            },
            gpu: with_gpu.then(|| Gpu {
                name: "RTX".into(),
                usage: (n * 2) as f64,
                temp: 50.0,
                mem: GpuMemory::default(),
                ..Gpu::default()
            }),
            mem: Mem {
                percent: (n + 10) as f64,
                used: n as f64 * 0.5,
                total: 32.0,
                ..Mem::default()
            },
            disk_io: DiskIo {
                read_bytes_per_sec: n * 100,
                write_bytes_per_sec: n * 50,
                read_iops: n,
                write_iops: n * 2,
                ..DiskIo::default()
            },
            network: Throughput {
                rx_bytes_per_sec: n * 1000,
                tx_bytes_per_sec: n * 500,
            },
            disks: mounts
                .iter()
                .map(|&(dev, mount, rate)| DiskInfo {
                    device: dev.into(),
                    mountpoint: mount.into(),
                    total: 500.0,
                    io: rate.map(|r| DiskIo {
                        read_bytes_per_sec: r,
                        write_bytes_per_sec: 0,
                        read_iops: 0,
                        write_iops: 0,
                        ..DiskIo::default()
                    }),
                    ..DiskInfo::default()
                })
                .collect(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn ring_caps_length_and_slices_requested_tail() {
        let store = HistoryStore::with_capacity(4);
        for i in 1..=6 {
            store.record_at(
                i * 1000,
                &sample(i, true, &[("C:\\", "C:\\", Some(i * 10))]),
            );
        }

        let all = store.tail(100);
        assert_eq!(all.ts_ms, vec![3000, 4000, 5000, 6000]);
        assert_eq!(all.cpu, vec![3.0, 4.0, 5.0, 6.0]);
        assert_eq!(
            all.cpu_temp,
            vec![Some(43.0), Some(44.0), Some(45.0), Some(46.0)]
        );
        assert_eq!(all.gpu, vec![Some(6.0), Some(8.0), Some(10.0), Some(12.0)]);
        assert_eq!(
            all.gpu_temp,
            vec![Some(50.0), Some(50.0), Some(50.0), Some(50.0)]
        );
        assert_eq!(all.mem_percent, vec![13.0, 14.0, 15.0, 16.0]);
        assert_eq!(all.mem_used, vec![1.5, 2.0, 2.5, 3.0]);
        assert_eq!(all.disk_read, vec![300, 400, 500, 600]);
        assert_eq!(all.disk_write, vec![150, 200, 250, 300]);
        assert_eq!(all.rx, vec![3000, 4000, 5000, 6000]);
        assert_eq!(all.tx, vec![1500, 2000, 2500, 3000]);
        assert_eq!(all.disks.get("C:\\"), Some(&vec![30, 40, 50, 60]));

        let last_two = store.tail(2);
        assert_eq!(last_two.ts_ms, vec![5000, 6000]);
        assert_eq!(last_two.disks.get("C:\\"), Some(&vec![50, 60]));

        // Zero clamps cleanly to 1.
        let one = store.tail(0);
        assert_eq!(one.ts_ms, vec![6000]);
    }

    #[test]
    fn removed_mounts_are_pruned_and_non_finite_values_become_zero() {
        let store = HistoryStore::with_capacity(10);
        store.record_at(
            1000,
            &sample(
                1,
                false,
                &[("C:\\", "C:\\", Some(100)), ("D:\\", "D:\\", Some(200))],
            ),
        );
        let mut bad = sample(2, false, &[("C:\\", "C:\\", Some(300))]);
        bad.cpu.usage = f64::NAN;
        bad.mem.percent = f64::INFINITY;
        store.record_at(2000, &bad);

        let points = store.tail(CAPACITY);
        assert_eq!(points.cpu, vec![1.0, 0.0]);
        assert_eq!(points.mem_percent, vec![11.0, 0.0]);
        assert_eq!(points.gpu, vec![None, None]);
        assert_eq!(points.gpu_temp, vec![None, None]);
        assert_eq!(points.disks.get("C:\\"), Some(&vec![100, 300]));
        assert!(!points.disks.contains_key("D:\\"));
    }

    #[test]
    fn empty_store_returns_empty_series() {
        let store = HistoryStore::default();
        let res = store.response(CAPACITY, 1000);
        assert!(res.now_ms > 0);
        assert_eq!(res.interval_ms, 1000);
        assert!(res.points.ts_ms.is_empty());
        assert!(res.points.disks.is_empty());
    }

    #[test]
    fn single_disk_without_io_keeps_idle_ticks_and_f32_overflow_becomes_zero() {
        let store = HistoryStore::with_capacity(10);
        let mut idle = sample(0, false, &[("/dev/sda1", "/", None)]);
        idle.cpu.usage = f64::MAX;
        store.record_at(1000, &idle);

        let busy = sample(1, false, &[("/dev/sda1", "/", None)]);
        store.record_at(2000, &busy);

        let points = store.tail(10);
        // f64::MAX overflows f32 to infinity -> clamped to 0.0.
        assert_eq!(points.cpu, vec![0.0, 1.0]);
        // Idle 0 B/s tick stays aligned with busy tick on single-disk fallback.
        assert_eq!(points.disks.get("/"), Some(&vec![0, 150]));
    }
}
