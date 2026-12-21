use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use sysinfo::Disks;

use crate::snapshot::{Disk, DiskInfo, DiskIo};

use super::bytes_to_gib;

/// Byte counts for one mounted filesystem, already reduced to the four
/// numbers the wire format carries.
struct Usage {
    total: u64,
    used: u64,
    free: u64,
    percent: f64,
}

impl Usage {
    /// ``percent = used / (used + free) * 100``: df's denominator, not
    /// ``total``. The two differ by the reserved-for-root blocks on ext4
    /// (~5% by default) and by per-user quotas on NTFS.
    fn new(total: u64, used: u64, free: u64) -> Self {
        let denom = used.saturating_add(free);
        let percent = if denom > 0 {
            super::round1(used as f64 / denom as f64 * 100.0)
        } else {
            0.0
        };
        Self {
            total,
            used,
            free,
            percent,
        }
    }
}

/// Mirrors psutil's exact arithmetic on Unix:
///
/// - ``total = f_blocks * f_frsize``
/// - ``used  = (f_blocks - f_bfree) * f_frsize`` (the reserved-for-root
///   blocks are in ``f_bfree``, so they count as neither used nor free,
///   and ``used + free`` falls short of ``total`` by them; sysinfo's
///   ``total - available`` counts them as used)
/// - ``free  = f_bavail * f_frsize``
///
/// Matching psutil here is what keeps the dashboard's "10.8% used" number
/// from drifting from ``df -h``.
#[cfg(unix)]
fn fs_usage(path: &Path) -> Option<Usage> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs is plain-old-data, so all-zeroes is a valid value,
    // and c_path is a NUL-terminated string that outlives the call.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let frsize = st.f_frsize as u64;
    let blocks = st.f_blocks as u64;
    let total = blocks.saturating_mul(frsize);
    let used = blocks
        .saturating_sub(st.f_bfree as u64)
        .saturating_mul(frsize);
    let free = (st.f_bavail as u64).saturating_mul(frsize);
    Some(Usage::new(total, used, free))
}

/// Windows equivalent of ``statvfs``, via ``GetDiskFreeSpaceExW``:
///
/// - ``total = TotalNumberOfBytes``
/// - ``used  = TotalNumberOfBytes - TotalNumberOfFreeBytes`` (psutil's
///   definition)
/// - ``free  = FreeBytesAvailableToCaller`` (honours disk quotas, the same
///   role ``f_bavail`` plays on Unix)
///
/// Called every tick: sysinfo only refreshes its own stored usage when the
/// disk list is re-scanned, which the sampler does every 60 ticks (once a
/// minute at the default 1 s tick).
#[cfg(windows)]
fn fs_usage(path: &Path) -> Option<Usage> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut avail_to_caller = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    // SAFETY: ``wide`` is NUL-terminated and outlives the call; the three
    // out-pointers are valid u64 slots.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail_to_caller,
            &mut total,
            &mut total_free,
        )
    };
    if ok == 0 {
        return None;
    }
    Some(Usage::new(
        total,
        total.saturating_sub(total_free),
        avail_to_caller,
    ))
}

#[cfg(not(any(unix, windows)))]
fn fs_usage(_path: &Path) -> Option<Usage> {
    None
}

fn usage_for(d: &sysinfo::Disk) -> Usage {
    // Platform call failed (e.g. a drive was ejected between the list
    // refresh and now): fall back to sysinfo's last-known view. Less
    // accurate (no reserved-block accounting) but always available.
    fs_usage(d.mount_point()).unwrap_or_else(|| {
        let total = d.total_space();
        let free = d.available_space();
        Usage::new(total, total.saturating_sub(free), free)
    })
}

/// The partition reported as the top-level ``disk``: ``/`` on Unix, the
/// system drive (``%SystemDrive%``, almost always ``C:``) on Windows.
fn is_primary_mount(mount: &Path) -> bool {
    #[cfg(windows)]
    {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let mount = mount.to_string_lossy();
        let mount = mount.trim_end_matches('\\');
        mount.eq_ignore_ascii_case(drive.trim_end_matches('\\'))
    }
    #[cfg(not(windows))]
    {
        mount == Path::new("/")
    }
}

pub fn collect_root(disks: &Disks) -> Disk {
    let target = disks
        .iter()
        .find(|d| is_primary_mount(d.mount_point()))
        .or_else(|| disks.iter().next());

    let Some(d) = target else {
        return Disk::default();
    };
    let u = usage_for(d);
    Disk {
        total: bytes_to_gib(u.total),
        used: bytes_to_gib(u.used),
        free: bytes_to_gib(u.free),
        percent: u.percent,
    }
}

/// Every listed volume's counters as they stood at the last tick, by
/// mount point, for the next tick to take its rates from.
#[derive(Debug, Default)]
pub struct VolumeIoPrev {
    at: Option<Instant>,
    counters: HashMap<String, IoCounters>,
}

/// Every disk worth listing, the primary one first, each with its own
/// reads and writes since the last call and optional drive temperature from
/// the slow-tier cache.
// Only Linux filters entries out; elsewhere every listed disk is kept.
#[cfg_attr(not(target_os = "linux"), allow(clippy::unnecessary_filter_map))]
pub fn collect_all(
    disks: &Disks,
    prev: &mut VolumeIoPrev,
    temps: &HashMap<String, f64>,
) -> Vec<DiskInfo> {
    #[cfg(target_os = "linux")]
    let nodev = nodev_filesystems();
    #[cfg(target_os = "linux")]
    let stats = diskstats();

    let now = Instant::now();
    let elapsed = prev.at.map(|at| now.duration_since(at).as_secs_f64());
    let mut counters = HashMap::new();

    let mut list: Vec<DiskInfo> = disks
        .iter()
        .filter_map(|d| {
            let fstype = d.file_system().to_string_lossy().into_owned();
            let mountpoint = d.mount_point().to_string_lossy().into_owned();

            // psutil's ``disk_partitions(all=False)`` filters partitions
            // whose device is empty/synthetic OR whose fstype is marked
            // ``nodev`` in /proc/filesystems (i.e. pseudo filesystems
            // like tmpfs, proc, sysfs, overlay, 9p, fuse.snapfuse, ...).
            // Match that on Linux; on other platforms, sysinfo's list is
            // already physical-only (fixed + removable drives on Windows).
            #[cfg(target_os = "linux")]
            let device = {
                let device = d.name().to_string_lossy().into_owned();
                if !device.starts_with('/') || nodev.contains(&fstype) {
                    return None;
                }
                device
            };

            // sysinfo's Windows ``name()`` is the volume *label* ("Windows",
            // "Data", often empty), not a device path. psutil reports the
            // drive root as the device there, so do the same.
            #[cfg(windows)]
            let device = mountpoint.clone();

            #[cfg(not(any(target_os = "linux", windows)))]
            let device = d.name().to_string_lossy().into_owned();

            #[cfg(windows)]
            let label = d.name().to_string_lossy().trim().to_string();
            #[cfg(not(windows))]
            let label = String::new();

            #[cfg(target_os = "linux")]
            let read = stat_name(&device).and_then(|name| stats.get(&name).copied());
            #[cfg(windows)]
            let read = volume_io_counters(&mountpoint);
            #[cfg(not(any(target_os = "linux", windows)))]
            let read: Option<IoCounters> = None;

            // Nothing to measure from on the first reading of a volume,
            // which then says zero, as the machine's own total does.
            let io = read.map(|now_c| match (prev.counters.get(&mountpoint), elapsed) {
                (Some(last), Some(elapsed)) => rates(now_c, *last, elapsed),
                _ => DiskIo::default(),
            });
            if let Some(now_c) = read {
                counters.insert(mountpoint.clone(), now_c);
            }

            let temp = temps.get(&mountpoint).copied();
            let u = usage_for(d);
            Some(DiskInfo {
                device,
                mountpoint,
                label,
                fstype,
                total: bytes_to_gib(u.total),
                used: bytes_to_gib(u.used),
                free: bytes_to_gib(u.free),
                percent: u.percent,
                io,
                temp,
            })
        })
        .collect();

    prev.at = Some(now);
    prev.counters = counters;
    // The one reported as ``disk`` leads; the rest stay as listed.
    list.sort_by_key(|d| !is_primary_mount(Path::new(&d.mountpoint)));
    list
}

#[cfg(target_os = "linux")]
fn nodev_filesystems() -> std::collections::HashSet<String> {
    // /proc/filesystems lines are either "nodev<TAB><fstype>" or
    // "<TAB><fstype>". We collect the nodev set; everything else is
    // implicitly a "physical" filesystem worth surfacing.
    let mut set = std::collections::HashSet::new();
    let Ok(raw) = std::fs::read_to_string("/proc/filesystems") else {
        return set;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("nodev") {
            set.insert(rest.trim().to_string());
        }
    }
    // Snap loops show up as ``fuse.snapfuse`` which /proc/filesystems
    // doesn't list directly — they register through the generic ``fuse``
    // entry. psutil filters them via the device path heuristic, but to
    // be safe we add common fuse-ish pseudo entries here.
    set.insert("fuse.snapfuse".into());
    set
}

/// How a platform's disk counters express busy time, carried inside the same
/// read or IOCTL that already collects byte and op counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum BusySource {
    #[default]
    None,
    /// Linux ``/proc/diskstats`` column 12: cumulative milliseconds spent doing I/O.
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    BusyTimeMs(u64),
    /// Windows ``DISK_PERFORMANCE``: cumulative 100-ns ``IdleTime`` and ``QueryTime``.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    WindowsIdleQuery { idle_100ns: u64, query_100ns: u64 },
}

/// Cumulative disk counters since boot for one device (a partition, volume,
/// or whole physical drive).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct IoCounters {
    read_bytes: u64,
    write_bytes: u64,
    read_ops: u64,
    write_ops: u64,
    /// Cumulative time spent servicing read + write requests, in microseconds.
    rw_time_us: u64,
    busy: BusySource,
    /// Instantaneous number of in-flight I/O operations.
    queue_depth: Option<u32>,
}

/// Busy share of ``elapsed`` seconds in percent (``0.0``..=``100.0``), or
/// ``None`` when counters reset or busy timing is unavailable.
fn busy_percent(now: BusySource, last: BusySource, elapsed: f64) -> Option<f64> {
    if elapsed <= 0.0 || !elapsed.is_finite() {
        return None;
    }
    match (now, last) {
        (BusySource::BusyTimeMs(cur), BusySource::BusyTimeMs(old)) => {
            if cur < old {
                return None;
            }
            let delta_ms = (cur - old) as f64;
            Some(super::round1(
                (delta_ms / (elapsed * 1000.0) * 100.0).clamp(0.0, 100.0),
            ))
        }
        (
            BusySource::WindowsIdleQuery {
                idle_100ns: cur_idle,
                query_100ns: cur_query,
            },
            BusySource::WindowsIdleQuery {
                idle_100ns: old_idle,
                query_100ns: old_query,
            },
        ) => {
            if cur_query < old_query {
                return None;
            }
            let dq = cur_query - old_query;
            if dq == 0 {
                return Some(0.0);
            }
            let di = cur_idle.saturating_sub(old_idle);
            let pct = ((1.0 - di as f64 / dq as f64) * 100.0).clamp(0.0, 100.0);
            Some(super::round1(pct))
        }
        _ => None,
    }
}

/// What was read and written between two readings of the same counters,
/// ``elapsed`` seconds apart, per second, alongside saturation and mean
/// request latency. Counters that went backwards (a volume taken away and
/// put back) count as nothing.
fn rates(now: IoCounters, last: IoCounters, elapsed: f64) -> DiskIo {
    if elapsed <= 0.0 {
        return DiskIo::default();
    }
    let rate = |cur: u64, old: u64| (cur.saturating_sub(old) as f64 / elapsed).round() as u64;
    let delta_ops = now
        .read_ops
        .saturating_sub(last.read_ops)
        .saturating_add(now.write_ops.saturating_sub(last.write_ops));
    let avg_await_ms =
        if delta_ops > 0 && now.busy != BusySource::None && now.rw_time_us >= last.rw_time_us {
            let delta_us = now.rw_time_us - last.rw_time_us;
            Some(super::round2(delta_us as f64 / 1000.0 / delta_ops as f64))
        } else {
            None
        };
    DiskIo {
        read_bytes_per_sec: rate(now.read_bytes, last.read_bytes),
        write_bytes_per_sec: rate(now.write_bytes, last.write_bytes),
        read_iops: rate(now.read_ops, last.read_ops),
        write_iops: rate(now.write_ops, last.write_ops),
        busy_percent: busy_percent(now.busy, last.busy, elapsed),
        avg_await_ms,
        queue_depth: now.queue_depth,
    }
}

/// Combines per-physical-drive deltas into whole-machine ``DiskIo``: sums
/// throughput, IOPS and queue depth, takes the maximum busy% across drives
/// (bottleneck saturation), and computes the ops-weighted mean latency.
#[cfg_attr(not(any(target_os = "linux", windows, test)), allow(dead_code))]
fn aggregate_rates(
    now_map: &HashMap<String, IoCounters>,
    last_map: &HashMap<String, IoCounters>,
    elapsed: f64,
) -> DiskIo {
    if elapsed <= 0.0 {
        return DiskIo::default();
    }
    let mut read_bps: u64 = 0;
    let mut write_bps: u64 = 0;
    let mut read_iops: u64 = 0;
    let mut write_iops: u64 = 0;
    let mut max_busy: Option<f64> = None;
    let mut total_rw_us: u64 = 0;
    let mut total_ops_for_await: u64 = 0;
    let mut total_queue: u32 = 0;
    let mut any_queue = false;

    for (key, &now_c) in now_map {
        let Some(&last_c) = last_map.get(key) else {
            continue;
        };
        let one = rates(now_c, last_c, elapsed);
        read_bps = read_bps.saturating_add(one.read_bytes_per_sec);
        write_bps = write_bps.saturating_add(one.write_bytes_per_sec);
        read_iops = read_iops.saturating_add(one.read_iops);
        write_iops = write_iops.saturating_add(one.write_iops);
        if let Some(b) = one.busy_percent {
            max_busy = Some(max_busy.map_or(b, |prev| prev.max(b)));
        }
        if now_c.busy != BusySource::None && now_c.rw_time_us >= last_c.rw_time_us {
            let d_ops = now_c
                .read_ops
                .saturating_sub(last_c.read_ops)
                .saturating_add(now_c.write_ops.saturating_sub(last_c.write_ops));
            if d_ops > 0 {
                total_rw_us = total_rw_us.saturating_add(now_c.rw_time_us - last_c.rw_time_us);
                total_ops_for_await = total_ops_for_await.saturating_add(d_ops);
            }
        }
        if let Some(q) = one.queue_depth {
            total_queue = total_queue.saturating_add(q);
            any_queue = true;
        }
    }

    let avg_await_ms = (total_ops_for_await > 0)
        .then(|| super::round2(total_rw_us as f64 / 1000.0 / total_ops_for_await as f64));

    DiskIo {
        read_bytes_per_sec: read_bps,
        write_bytes_per_sec: write_bps,
        read_iops,
        write_iops,
        busy_percent: max_busy,
        avg_await_ms,
        queue_depth: any_queue.then_some(total_queue),
    }
}

#[derive(Clone, Debug)]
pub struct DiskIoPrev {
    at: Instant,
    drives: HashMap<String, IoCounters>,
}

#[cfg(target_os = "linux")]
fn whole_disks() -> std::collections::HashSet<String> {
    // /sys/block contains one entry per whole-disk block device; partitions
    // sit *inside* those entries (e.g. /sys/block/sda/sda1). Summing only
    // whole-disk rows from /proc/diskstats avoids double-counting bytes
    // attributed to both a disk and its constituent partitions.
    let mut set = std::collections::HashSet::new();
    let Ok(rd) = std::fs::read_dir("/sys/block") else {
        return set;
    };

    // Skip failed entries, e.g. permission-denied vfs.
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("loop") || name.starts_with("ram") {
            continue;
        }
        set.insert(name);
    }
    set
}

/// ``/proc/diskstats``: the counters of every block device, whole disks
/// and their partitions alike, by the kernel's name for each ("sda",
/// "sda1", "nvme0n1p2", "dm-0").
#[cfg(target_os = "linux")]
fn diskstats() -> HashMap<String, IoCounters> {
    let Ok(raw) = std::fs::read_to_string("/proc/diskstats") else {
        return HashMap::new();
    };
    parse_diskstats(&raw)
}

#[cfg(any(target_os = "linux", test))]
fn parse_diskstats(raw: &str) -> HashMap<String, IoCounters> {
    let mut all = HashMap::new();
    for line in raw.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 14 {
            continue;
        }
        // /proc/diskstats column order (0-indexed, after the leading
        // major/minor/dev fields):
        //   3: reads completed    5: sectors read      6: ms spent reading
        //   7: writes completed   9: sectors written  10: ms spent writing
        //  11: I/Os in progress  12: ms spent doing I/Os
        let num = |i: usize| f[i].parse::<u64>().unwrap_or(0);
        let rw_ms = num(6).saturating_add(num(10));
        let queue = u32::try_from(num(11)).unwrap_or(u32::MAX);
        all.insert(
            f[2].to_string(),
            IoCounters {
                read_ops: num(3),
                write_ops: num(7),
                // Sectors here are 512 bytes whatever the device's own
                // sector size — see Documentation/iostats.rst.
                read_bytes: num(5).saturating_mul(512),
                write_bytes: num(9).saturating_mul(512),
                rw_time_us: rw_ms.saturating_mul(1000),
                busy: BusySource::BusyTimeMs(num(12)),
                queue_depth: Some(queue),
            },
        );
    }
    all
}

/// The kernel's name for a mounted device, which is what its row in
/// ``/proc/diskstats`` goes by: ``/dev/sda1`` is "sda1", and a name that
/// is only a link (``/dev/mapper/vg-root``, ``/dev/disk/by-uuid/…``) is
/// whatever it points to ("dm-0").
#[cfg(target_os = "linux")]
fn stat_name(device: &str) -> Option<String> {
    let real = std::fs::canonicalize(device).ok()?;
    Some(real.file_name()?.to_string_lossy().into_owned())
}

#[cfg(target_os = "linux")]
fn read_io_counters(_drives: &mut PhysicalDrives) -> Option<HashMap<String, IoCounters>> {
    let stats = diskstats();
    if stats.is_empty() {
        return None;
    }
    let allowed = whole_disks();
    let per_drive: HashMap<String, IoCounters> = stats
        .into_iter()
        .filter(|(name, _)| allowed.contains(name))
        .collect();
    (!per_drive.is_empty()).then_some(per_drive)
}

/// ``IOCTL_DISK_PERFORMANCE`` on one device: a physical drive
/// (``\\.\PhysicalDrive0``) or a volume (``\\.\C:``). The counters run
/// from when the machine started, whoever asks. Opening the device with
/// zero access rights is enough for this IOCTL, so it works without
/// admin.
#[cfg(windows)]
fn disk_performance(device: &str) -> Option<IoCounters> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE};

    let path: Vec<u16> = device.encode_utf16().chain([0]).collect();
    // SAFETY: ``path`` is NUL-terminated and outlives the call; the
    // handle is closed below on every path that opened it.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: DISK_PERFORMANCE is plain-old-data; the output buffer
    // and its size describe the same local.
    let mut perf: DISK_PERFORMANCE = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_PERFORMANCE,
            std::ptr::null(),
            0,
            (&mut perf as *mut DISK_PERFORMANCE).cast(),
            std::mem::size_of::<DISK_PERFORMANCE>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: ``handle`` came from a successful CreateFileW above.
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    // ``ReadTime``, ``WriteTime``, ``IdleTime`` and ``QueryTime`` are in
    // 100-nanosecond ticks.
    let rw_100ns = (perf.ReadTime.max(0) as u64).saturating_add(perf.WriteTime.max(0) as u64);
    Some(IoCounters {
        read_bytes: perf.BytesRead.max(0) as u64,
        write_bytes: perf.BytesWritten.max(0) as u64,
        read_ops: u64::from(perf.ReadCount),
        write_ops: u64::from(perf.WriteCount),
        rw_time_us: rw_100ns / 10,
        busy: BusySource::WindowsIdleQuery {
            idle_100ns: perf.IdleTime.max(0) as u64,
            query_100ns: perf.QueryTime.max(0) as u64,
        },
        queue_depth: Some(perf.QueueDepth),
    })
}

/// Cached indices of active Windows physical drives (``\\.\PhysicalDriveN``)
/// discovered on the 60-tick disk list cadence so fast ticks do not issue 32
/// failing ``CreateFileW`` syscalls every second. Zero-sized on non-Windows.
#[derive(Debug, Default)]
pub struct PhysicalDrives {
    #[cfg(windows)]
    indices: Vec<u32>,
    #[cfg(windows)]
    scanned: bool,
}

impl PhysicalDrives {
    /// Re-scans physical drive slots (called on tick 0 and every 60 ticks).
    pub fn refresh(&mut self) {
        #[cfg(windows)]
        {
            const MAX_PHYSICAL_DRIVES: u32 = 32;
            self.indices.clear();
            for n in 0..MAX_PHYSICAL_DRIVES {
                if disk_performance(&format!(r"\\.\PhysicalDrive{n}")).is_some() {
                    self.indices.push(n);
                }
            }
            self.scanned = true;
        }
    }
}

/// Read counters for every discovered ``\\.\PhysicalDriveN``, the same source
/// psutil's ``disk_io_counters`` uses. Querying physical drives rather
/// than volumes avoids double-counting a disk with several partitions,
/// the Windows analogue of the whole-disk filter on Linux.
#[cfg(windows)]
fn read_io_counters(drives: &mut PhysicalDrives) -> Option<HashMap<String, IoCounters>> {
    if !drives.scanned {
        drives.refresh();
    }
    let mut map = HashMap::with_capacity(drives.indices.len());
    for &n in &drives.indices {
        let dev = format!(r"\\.\PhysicalDrive{n}");
        if let Some(one) = disk_performance(&dev) {
            map.insert(dev, one);
        }
    }
    (!map.is_empty()).then_some(map)
}

/// The counters of the volume mounted at a drive root (``C:\``). A volume
/// sysinfo lists at a folder mount instead has no letter to open it by,
/// and so no counters.
#[cfg(windows)]
fn volume_io_counters(mountpoint: &str) -> Option<IoCounters> {
    disk_performance(&volume_device(mountpoint)?)
}

/// ``C:\`` as the device to open for it, ``\\.\C:``.
#[cfg(any(windows, test))]
fn volume_device(mountpoint: &str) -> Option<String> {
    let drive = mountpoint.strip_suffix('\\').unwrap_or(mountpoint);
    let mut chars = drive.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(letter), Some(':'), None) if letter.is_ascii_alphabetic() => {
            Some(format!(r"\\.\{letter}:"))
        }
        _ => None,
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn read_io_counters(_drives: &mut PhysicalDrives) -> Option<HashMap<String, IoCounters>> {
    None
}

pub fn collect_io(prev: &mut Option<DiskIoPrev>, drives: &mut PhysicalDrives) -> DiskIo {
    let Some(now_map) = read_io_counters(drives) else {
        return DiskIo::default();
    };
    let now = Instant::now();
    let Some(last) = prev.replace(DiskIoPrev {
        at: now,
        drives: now_map,
    }) else {
        return DiskIo::default();
    };
    let Some(current) = prev.as_ref() else {
        return DiskIo::default();
    };
    aggregate_rates(
        &current.drives,
        &last.drives,
        now.duration_since(last.at).as_secs_f64(),
    )
}

/// Plausible storage drive temperature range in °C. Filters out unset (0 °C)
/// and sentinel values from drives without thermal sensors.
#[cfg(any(windows, target_os = "linux", test))]
const DRIVE_PLAUSIBLE_C: std::ops::RangeInclusive<f64> = 5.0..=110.0;

/// Read drive temperatures keyed by mount point, called on the very slow
/// cadence (every 30 ticks) so fast ticks do zero extra storage IOCTLs or
/// sysfs walks.
pub fn collect_temps(disks: &Disks) -> HashMap<String, f64> {
    #[cfg(windows)]
    {
        collect_temps_windows(disks)
    }
    #[cfg(target_os = "linux")]
    {
        collect_temps_linux(disks)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = disks;
        HashMap::new()
    }
}

/// Strips a Linux partition suffix from a kernel block device name:
/// ``nvme0n1p2`` -> ``nvme0n1``, ``mmcblk0p1`` -> ``mmcblk0``, ``sda1`` -> ``sda``.
#[cfg(any(target_os = "linux", test))]
fn base_block_device(name: &str) -> &str {
    // NVMe / MMC / loop partitions end with ``p<digits>`` after a digit.
    if let Some(pos) = name.rfind('p')
        && pos > 0
        && pos + 1 < name.len()
        && name.as_bytes()[pos - 1].is_ascii_digit()
        && name[pos + 1..].bytes().all(|b| b.is_ascii_digit())
    {
        return &name[..pos];
    }
    // SCSI / virtio / IDE partitions end with trailing digits (``sda1`` -> ``sda``).
    if !name.starts_with("dm-")
        && !name.starts_with("md")
        && !name.starts_with("loop")
        && !name.starts_with("nvme")
        && !name.starts_with("mmcblk")
    {
        let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
        if !trimmed.is_empty() && trimmed.len() < name.len() {
            return trimmed;
        }
    }
    name
}

#[cfg(any(target_os = "linux", test))]
fn parse_hwmon_drive_temp(raw: &str) -> Option<f64> {
    let milli = raw.trim().parse::<i64>().ok()?;
    let celsius = super::round1(milli as f64 / 1000.0);
    DRIVE_PLAUSIBLE_C.contains(&celsius).then_some(celsius)
}

#[cfg(target_os = "linux")]
fn read_block_temp_linux(base: &str) -> Option<f64> {
    let candidates = [
        std::path::PathBuf::from(format!("/sys/block/{base}/device/hwmon")),
        std::path::PathBuf::from(format!("/sys/block/{base}/device/device/hwmon")),
    ];
    for hwmon_root in candidates {
        let Ok(entries) = std::fs::read_dir(hwmon_root) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("temp1_input"))
                && let Some(temp) = parse_hwmon_drive_temp(&raw)
            {
                return Some(temp);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn collect_temps_linux(disks: &Disks) -> HashMap<String, f64> {
    let mut by_base: HashMap<String, Option<f64>> = HashMap::new();
    let mut out = HashMap::new();
    for d in disks.iter() {
        let device = d.name().to_string_lossy();
        if !device.starts_with('/') {
            continue;
        }
        let Some(kname) = stat_name(&device) else {
            continue;
        };
        let mut base = base_block_device(&kname).to_string();
        // Follow stacked unambiguous dm-slaves (e.g. LVM-on-LUKS on NVMe),
        // bounded to 4 hops to guard against cycles or deep virtual stacks.
        for _ in 0..4 {
            if !base.starts_with("dm-") {
                break;
            }
            let Ok(mut slaves) = std::fs::read_dir(format!("/sys/class/block/{base}/slaves"))
            else {
                break;
            };
            let (Some(Ok(first)), None) = (slaves.next(), slaves.next()) else {
                break;
            };
            let slave = first.file_name().to_string_lossy().into_owned();
            let next = base_block_device(&slave).to_string();
            if next == base {
                break;
            }
            base = next;
        }
        let temp = *by_base
            .entry(base.clone())
            .or_insert_with(|| read_block_temp_linux(&base));
        if let Some(t) = temp {
            out.insert(d.mount_point().to_string_lossy().into_owned(), t);
        }
    }
    out
}

/// Safely extracts the first plausible drive temperature (in °C) from a raw
/// ``STORAGE_TEMPERATURE_DATA_DESCRIPTOR`` buffer returned by
/// ``IOCTL_STORAGE_QUERY_PROPERTY``. Reading at byte offsets avoids casting
/// unvalidated driver bytes into Rust ``bool`` fields.
#[cfg(windows)]
fn parse_windows_temp_descriptor(buf: &[u8]) -> Option<f64> {
    use windows_sys::Win32::System::Ioctl::{
        STORAGE_TEMPERATURE_DATA_DESCRIPTOR, STORAGE_TEMPERATURE_INFO,
        STORAGE_TEMPERATURE_VALUE_NOT_REPORTED,
    };

    let info_count_off = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, InfoCount);
    let info_base = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, TemperatureInfo);
    let temp_off = std::mem::offset_of!(STORAGE_TEMPERATURE_INFO, Temperature);
    let info_size = std::mem::size_of::<STORAGE_TEMPERATURE_INFO>();

    if buf.len() < info_base + info_size {
        return None;
    }
    let count = u16::from_ne_bytes([buf[info_count_off], buf[info_count_off + 1]]) as usize;
    let max_entries = (buf.len() - info_base) / info_size;
    let entries = count.min(max_entries);

    for i in 0..entries {
        let off = info_base + i * info_size + temp_off;
        let raw = i16::from_ne_bytes([buf[off], buf[off + 1]]);
        if raw == STORAGE_TEMPERATURE_VALUE_NOT_REPORTED as i16 {
            continue;
        }
        let celsius = f64::from(raw);
        if DRIVE_PLAUSIBLE_C.contains(&celsius) {
            return Some(celsius);
        }
    }
    None
}

#[cfg(windows)]
fn volume_disk_number(volume_dev: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::VOLUME_DISK_EXTENTS;

    let path: Vec<u16> = volume_dev.encode_utf16().chain([0]).collect();
    // SAFETY: ``path`` is NUL-terminated; handle is closed below on every path.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut extents = VOLUME_DISK_EXTENTS::default();
    let mut returned = 0u32;
    // SAFETY: ``extents`` is a valid, aligned writable ``VOLUME_DISK_EXTENTS``.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            std::ptr::null(),
            0,
            (&mut extents as *mut VOLUME_DISK_EXTENTS).cast(),
            std::mem::size_of::<VOLUME_DISK_EXTENTS>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: ``handle`` came from ``CreateFileW`` above.
    unsafe { CloseHandle(handle) };
    if ok == 0
        || (returned as usize) < std::mem::size_of::<VOLUME_DISK_EXTENTS>()
        || extents.NumberOfDiskExtents == 0
    {
        return None;
    }
    Some(extents.Extents[0].DiskNumber)
}

#[cfg(windows)]
fn query_storage_temp(device: &str) -> Option<f64> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
        StorageAdapterTemperatureProperty, StorageDeviceTemperatureProperty,
    };

    #[repr(C, align(8))]
    struct AlignedBuf([u8; 512]);

    let path: Vec<u16> = device.encode_utf16().chain([0]).collect();
    // SAFETY: ``path`` is NUL-terminated; handle is closed below on every path.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }

    let mut result = None;
    for prop in [
        StorageDeviceTemperatureProperty,
        StorageAdapterTemperatureProperty,
    ] {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: prop,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut buf = AlignedBuf([0u8; 512]);
        let mut returned = 0u32;
        // SAFETY: ``query`` and ``buf`` are valid, aligned stack buffers matching
        // the byte lengths passed to ``DeviceIoControl``.
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&query as *const STORAGE_PROPERTY_QUERY).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                buf.0.as_mut_ptr().cast(),
                buf.0.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok != 0
            && let Some(temp) =
                parse_windows_temp_descriptor(&buf.0[..buf.0.len().min(returned as usize)])
        {
            result = Some(temp);
            break;
        }
    }

    // SAFETY: ``handle`` came from ``CreateFileW`` above.
    unsafe { CloseHandle(handle) };
    result
}

#[cfg(windows)]
fn collect_temps_windows(disks: &Disks) -> HashMap<String, f64> {
    let mut by_drive: HashMap<u32, Option<f64>> = HashMap::new();
    let mut out = HashMap::new();

    for d in disks.iter() {
        let mountpoint = d.mount_point().to_string_lossy().into_owned();
        let Some(vol_dev) = volume_device(&mountpoint) else {
            continue;
        };
        let temp = if let Some(disk_num) = volume_disk_number(&vol_dev) {
            *by_drive.entry(disk_num).or_insert_with(|| {
                query_storage_temp(&format!(r"\\.\PhysicalDrive{disk_num}"))
                    .or_else(|| query_storage_temp(&vol_dev))
            })
        } else {
            query_storage_temp(&vol_dev)
        };
        if let Some(t) = temp {
            out.insert(mountpoint, t);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        BusySource, IoCounters, Usage, aggregate_rates, base_block_device, parse_diskstats,
        parse_hwmon_drive_temp, rates, volume_device,
    };

    #[test]
    fn percent_uses_df_denominator() {
        // 100 total, 10 reserved: used 45 + free 45 -> 50%, not 45%.
        let u = Usage::new(100, 45, 45);
        assert_eq!(u.percent, 50.0);
    }

    #[test]
    fn empty_filesystem_is_zero_percent() {
        assert_eq!(Usage::new(0, 0, 0).percent, 0.0);
    }

    #[test]
    fn primary_mount_matches_platform_root() {
        #[cfg(windows)]
        {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
            assert!(super::is_primary_mount(std::path::Path::new(&format!(
                "{drive}\\"
            ))));
            assert!(!super::is_primary_mount(std::path::Path::new("Z:\\")));
        }
        #[cfg(not(windows))]
        {
            assert!(super::is_primary_mount(std::path::Path::new("/")));
            assert!(!super::is_primary_mount(std::path::Path::new("/home")));
        }
    }

    #[test]
    fn diskstats_are_read_by_device_name() {
        let raw = "\
   8       0 sda 1000 0 80000 120 500 0 40000 80 3 450 0 0 0 0 0 0 0
   8       1 sda1 900 0 64000 100 400 0 32000 50 2 300 0 0 0 0 0 0 0
 253       0 dm-0 10 0 16 0 20 0 8 0 0 0 0 0 0 0 0 0 0
 too short
";
        let stats = parse_diskstats(raw);
        assert_eq!(stats.len(), 3);
        // Sectors are 512 bytes each.
        assert_eq!(
            stats["sda1"],
            IoCounters {
                read_bytes: 64000 * 512,
                write_bytes: 32000 * 512,
                read_ops: 900,
                write_ops: 400,
                rw_time_us: 150_000,
                busy: BusySource::BusyTimeMs(300),
                queue_depth: Some(2),
            }
        );
        assert_eq!(stats["dm-0"].write_bytes, 8 * 512);
    }

    #[test]
    fn rates_are_per_second_and_never_negative() {
        let counters = |bytes: u64, ops: u64| IoCounters {
            read_bytes: bytes,
            write_bytes: bytes * 2,
            read_ops: ops,
            write_ops: ops * 2,
            ..IoCounters::default()
        };
        let io = rates(counters(3000, 30), counters(1000, 10), 2.0);
        assert_eq!(
            (io.read_bytes_per_sec, io.write_bytes_per_sec),
            (1000, 2000)
        );
        assert_eq!((io.read_iops, io.write_iops), (10, 20));
        assert_eq!(io.busy_percent, None);
        assert_eq!(io.avg_await_ms, None);
        // Counters that start again from nothing, and no time passing.
        let io = rates(counters(10, 1), counters(1000, 10), 1.0);
        assert_eq!((io.read_bytes_per_sec, io.write_iops), (0, 0));
        assert_eq!(
            rates(counters(3000, 30), counters(1000, 10), 0.0).read_bytes_per_sec,
            0
        );
    }

    #[test]
    fn disk_saturation_latency_and_multi_drive_aggregation_work() {
        // Linux busy ms + await calculation.
        let linux_old = IoCounters {
            read_bytes: 0,
            write_bytes: 0,
            read_ops: 100,
            write_ops: 50,
            rw_time_us: 200_000,
            busy: BusySource::BusyTimeMs(1000),
            queue_depth: Some(1),
        };
        let linux_new = IoCounters {
            read_bytes: 1024,
            write_bytes: 2048,
            read_ops: 120,
            write_ops: 80,
            rw_time_us: 350_000, // +150 ms across 50 ops = 3.0 ms await
            busy: BusySource::BusyTimeMs(1500), // +500 ms over 1.0 s = 50% busy
            queue_depth: Some(4),
        };
        let io = rates(linux_new, linux_old, 1.0);
        assert_eq!(io.busy_percent, Some(50.0));
        assert_eq!(io.avg_await_ms, Some(3.0));
        assert_eq!(io.queue_depth, Some(4));

        // Windows 100-ns IdleTime / QueryTime busy% calculation + multi-drive aggregation.
        let win_a_old = IoCounters {
            read_ops: 10,
            write_ops: 10,
            rw_time_us: 10_000,
            busy: BusySource::WindowsIdleQuery {
                idle_100ns: 1_000_000,
                query_100ns: 10_000_000,
            },
            queue_depth: Some(0),
            ..IoCounters::default()
        };
        let win_a_new = IoCounters {
            read_ops: 20, // +10 ops
            write_ops: 10,
            rw_time_us: 30_000, // +20 ms (2.0 ms avg)
            busy: BusySource::WindowsIdleQuery {
                idle_100ns: 3_000_000,   // +2M idle
                query_100ns: 20_000_000, // +10M query -> 80% busy
            },
            queue_depth: Some(3),
            ..IoCounters::default()
        };
        let win_b_old = IoCounters {
            read_ops: 0,
            write_ops: 0,
            rw_time_us: 0,
            busy: BusySource::WindowsIdleQuery {
                idle_100ns: 0,
                query_100ns: 10_000_000,
            },
            queue_depth: Some(0),
            ..IoCounters::default()
        };
        let win_b_new = IoCounters {
            read_ops: 30, // +30 ops
            write_ops: 0,
            rw_time_us: 180_000, // +180 ms (6.0 ms avg)
            busy: BusySource::WindowsIdleQuery {
                idle_100ns: 9_000_000,   // +9M idle
                query_100ns: 20_000_000, // +10M query -> 10% busy
            },
            queue_depth: Some(1),
            ..IoCounters::default()
        };
        let old_map = std::collections::HashMap::from([
            ("a".to_string(), win_a_old),
            ("b".to_string(), win_b_old),
        ]);
        let new_map = std::collections::HashMap::from([
            ("a".to_string(), win_a_new),
            ("b".to_string(), win_b_new),
        ]);
        let agg = aggregate_rates(&new_map, &old_map, 1.0);
        // Max busy% across drives = 80%; ops-weighted await = (20+180) / (10+30) = 5.0 ms; queue = 3+1.
        assert_eq!(agg.busy_percent, Some(80.0));
        assert_eq!(agg.avg_await_ms, Some(5.0));
        assert_eq!(agg.queue_depth, Some(4));
    }

    #[test]
    fn a_drive_root_names_its_volume() {
        assert_eq!(volume_device("C:\\").as_deref(), Some(r"\\.\C:"));
        assert_eq!(volume_device("d:").as_deref(), Some(r"\\.\d:"));
        // A volume mounted in a folder has no letter to open it by.
        assert_eq!(volume_device("C:\\Mounts\\Data\\"), None);
        assert_eq!(volume_device("/"), None);
        assert_eq!(volume_device(""), None);
    }

    /// The counters must keep running between one look and the next, as
    /// each look opens the volume afresh: what is written in between has
    /// to show in them.
    #[cfg(windows)]
    #[test]
    fn a_volumes_counters_count_what_is_written_to_it() {
        use std::io::Write;

        const WRITTEN: u64 = 8 * 1024 * 1024;
        let folder = std::env::temp_dir();
        let drive: String = folder.to_string_lossy().chars().take(2).collect();
        let before = super::volume_io_counters(&drive).expect("the volume's counters can be read");

        let path = folder.join(format!("vigil-volume-io-{}.tmp", std::process::id()));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(&vec![0x5a; WRITTEN as usize]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let after = super::volume_io_counters(&drive);
        let _ = std::fs::remove_file(&path);

        let after = after.expect("the volume's counters can be read again");
        let grew = after.write_bytes.saturating_sub(before.write_bytes);
        assert!(
            grew >= WRITTEN / 2,
            "wrote {WRITTEN} bytes to {drive} and its counters grew by {grew}"
        );
        assert!(after.write_ops > before.write_ops);
    }

    #[test]
    fn linux_block_device_and_hwmon_temp_parsers_work() {
        assert_eq!(base_block_device("nvme0n1p2"), "nvme0n1");
        assert_eq!(base_block_device("nvme0n1"), "nvme0n1");
        assert_eq!(base_block_device("mmcblk0p1"), "mmcblk0");
        assert_eq!(base_block_device("sda1"), "sda");
        assert_eq!(base_block_device("vda12"), "vda");
        assert_eq!(base_block_device("dm-0"), "dm-0");
        assert_eq!(base_block_device("loop0"), "loop0");
        assert_eq!(base_block_device("loop0p1"), "loop0");
        assert_eq!(parse_hwmon_drive_temp("38500\n"), Some(38.5));
        assert_eq!(parse_hwmon_drive_temp("0\n"), None);
        assert_eq!(parse_hwmon_drive_temp("255000\n"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_temp_descriptor_parser_handles_composite_and_sentinel() {
        use windows_sys::Win32::System::Ioctl::{
            STORAGE_TEMPERATURE_DATA_DESCRIPTOR, STORAGE_TEMPERATURE_INFO,
            STORAGE_TEMPERATURE_VALUE_NOT_REPORTED,
        };

        let mut buf = [0u8; 256];
        let count_off = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, InfoCount);
        let base = std::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, TemperatureInfo);
        let temp_off = std::mem::offset_of!(STORAGE_TEMPERATURE_INFO, Temperature);
        let stride = std::mem::size_of::<STORAGE_TEMPERATURE_INFO>();

        // Two sensors: first reports NOT_REPORTED, second reports 41 °C.
        buf[count_off..count_off + 2].copy_from_slice(&2u16.to_ne_bytes());
        buf[base + temp_off..base + temp_off + 2]
            .copy_from_slice(&(STORAGE_TEMPERATURE_VALUE_NOT_REPORTED as i16).to_ne_bytes());
        buf[base + stride + temp_off..base + stride + temp_off + 2]
            .copy_from_slice(&41i16.to_ne_bytes());
        assert_eq!(super::parse_windows_temp_descriptor(&buf), Some(41.0));

        // Short buffer returns None safely.
        assert_eq!(super::parse_windows_temp_descriptor(&buf[..8]), None);
    }

    #[cfg(windows)]
    #[test]
    fn physical_drive_cache_discovers_drives_once_and_collects_io() {
        let mut drives = super::PhysicalDrives::default();
        assert!(!drives.scanned);
        drives.refresh();
        assert!(drives.scanned);
        // Should never panic even if no drives exist (e.g. minimal container).
        let mut prev = None;
        let first = super::collect_io(&mut prev, &mut drives);
        assert_eq!(first, crate::snapshot::DiskIo::default());
    }
}
