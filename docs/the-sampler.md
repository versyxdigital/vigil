# The sampler

The sampler is the single source of metric truth. Every other component is
either feeding the sampler ([config.rs](../src/config.rs), startup) or
consuming what it published: the HTTP and WebSocket handlers in
[server/](../src/server/), and on Windows the compact window in
[compact/](../src/compact/).

For the structural map, see [ARCHITECTURE.md](./ARCHITECTURE.md). For
end-to-end lifecycle, see [how-it-flows.md](./how-it-flows.md). For runtime
primitives, see [runtime-semantics.md](./runtime-semantics.md).

## Outer shape

```
Sampler                       (start/stop wrapper, owned by Supervisor in supervisor.rs)
├── period: watch::Sender<Duration>                  (the tick, watched by the running loop)
├── usage_thresholds: watch::Sender<UsageThresholds> (current usage bands, stamped on each Snapshot)
├── temp_thresholds: watch::Sender<TempThresholds>   (current temperature bands, stamped on each Snapshot)
├── json: Arc<CachedJson>                            (three lazily serialised Bytes buffers)
├── readings: watch::Sender<Arc<Snapshot>>           (the newest Snapshot, for the compact window)
├── stop: Arc<Notify>
└── handle: Option<JoinHandle<()>>                   (the tick task)
```

[sampler.rs](../src/sampler.rs).

`Sampler` itself is small — it owns the tick period, the tick task's
handle and the two outputs. The actual sysinfo state lives behind the
spawn boundary in `SamplerState`.

The [`Supervisor`](../src/supervisor.rs) owns it. `Supervisor::new` builds
it from `ws_push_interval`, main starts it once through
`Supervisor::start_sampler` (a failure there ends the process),
`Supervisor::adopt` changes its interval with `Sampler::set_interval` (see
[Changing the interval](#changing-the-interval)), and `Supervisor::shutdown`
stops it.

The interval is `ws_push_interval` passed through `tick_interval`: at least
0.1 s, at most 86,400 s (a day), and 0.1 s for NaN. The default is 1 s.
Settings accepts only 0.1 to 3600 s (`Settings::validate`), but a value
written into the settings file by hand is not checked, so the clamp is what
holds it.

## `SamplerState` — what gets refreshed

```rust
struct SamplerState {
    sys: System,                              // CPU, memory, processes
    disks: Disks,                             // mount list + sysinfo's stored usage
    networks: Networks,                       // per-interface counters
    sensors: Sensors,                         // CPU temperature & source (cpu-temp thread on Windows)
    gpu: metrics::gpu::Reader,                // graphics card (Windows PDH/D3DKMT, Linux sysfs/NVML, macOS IOKit/IOReport)
    users: Users,                             // uid/SID -> name lookup
    cores: u32,                               // logical CPUs, read when built
    physical_cores: Option<u32>,              // physical CPU cores when reported separately
    cpu_name: String,                         // tidied model, read when built
    modules: metrics::smbios::Modules,        // memory kind, maker, speed MT/s & DIMM slots
    cgroup_mem: Option<metrics::cgroup::CgroupMem>, // Linux cgroup v2 cap (None on bare metal)
    disk_io_prev: Option<DiskIoPrev>,         // machine-wide disk counters, for disk_io
    physical_drives: PhysicalDrives,          // cached active Windows PhysicalDrive slots (60-tick)
    volume_io_prev: VolumeIoPrev,             // per-mount disk counters, for disks[].io
    net_io_prev: Option<NetIoPrev>,           // each interface's rx/tx totals, for network
    tick: u64,
    process_scan_deferred: bool,              // wakes dormant scan immediately when viewers arrive
    last_near_threshold: bool,                // keeps scans active when metrics near alert thresholds
    cached_processes: Vec<Process>,           // top 10 by memory (5-tick active / 30-tick dormant)
    cached_processes_metric: String,          // "pss" or "rss"
    cached_processes_by_cpu: Vec<ProcessCpu>, // top 10 by CPU (5-tick active / 30-tick dormant)
    cached_processes_by_gpu: Vec<Process>,    // top 10 by GPU (5-tick active / 30-tick dormant, Windows & Linux)
    cached_pressure: Option<Pressure>,        // Linux PSI (5-tick slow tier)
    cached_battery: Option<Battery>,          // battery / AC status (15-tick slow tier)
    cached_disk_temps: HashMap<String, f64>,  // drive temperatures by mount (30-tick slow tier)
    cached_linux_speeds: HashMap<String, u64>,// Linux NIC speeds (5-tick slow tier)
    prev_self_cpu: Option<(Instant, u64)>,    // Vigil's own CPU time for Footprint
}
```

[sampler.rs](../src/sampler.rs).

Construction in [`SamplerState::new`](../src/sampler.rs) returns a `Result`
(sysinfo 0.40's constructors are fallible). Only the process refresh is
narrowed up front: `System::new_with_specifics` gets CPU and memory in full
and processes limited to memory, CPU and the owner's user id
([`metrics::process::refresh_kind`](../src/metrics/process.rs), which skips
the executable path, command line and the rest), and runs that refresh
once. `Disks`, `Networks` and `Users` start as empty lists that the first
`refresh` fills. The rest of the narrowing happens per call in `refresh`:
`refresh_cpu_usage` every tick and `refresh_cpu_frequency` on the slow tier,
rather than every CPU field at once, and a disk re-scan that asks for
storage only.

The constructor also starts the two readers that keep state of their own —
`Sensors` (sysinfo's `Components` on Unix, the `cpu-temp` thread on Windows)
and `gpu::Reader` (the `gpu` thread on Windows) — and reads the core count,
the CPU model and the SMBIOS table. Each Windows thread holds only a `Weak`
reference to what it publishes and returns at its next poll once that is
gone, so dropping a `SamplerState` ends its threads, and every new state
starts its own. A state is built when the sampler starts, and again only
after a failed tick (see [Tick loop](#tick-loop)). A new interval keeps it.

## Tiered refresh cadences

Profiling on a typical Linux host showed `processes_refresh` at ~63% of a
tick and `disks.refresh()` at ~13%. These rate limits are the difference
between ~11 ms/tick and ~3 ms/tick at idle:

| Cadence | What runs | Why |
|---|---|---|
| Every tick | CPU usage + per-core breakdown, memory + swap/pagefile (zero extra syscalls), the network interface list and counters (`networks.refresh(true)`), sysinfo's temperature sensors (Unix only); then every collector: CPU, multi-GPU readings, memory, usage for the primary disk, usage and I/O for every listed mount (attaching cached drive temps), machine-wide disk I/O, Windows `GetIfTable2` (NDIS filters + discards + link speeds in one call) or macOS `sysctl` `NET_RT_IFLIST2` (input/output drops + 64-bit link speeds), aggregate & per-interface network rates, uptime, interface names and statistics | Rates need a steady window; the rest are cheap point reads (the per-mount usage walk is about 30 µs in all) |
| Every 5 ticks (`PROCESS_SCAN_EVERY`, stretched to `DORMANT_PROCESS_SCAN_EVERY` = 30 when idle) | CPU frequency, Linux PSI (`/proc/pressure`), Linux NIC link speeds (`/sys/class/net/*/speed`), and — when active — the user list, full process scan, Windows/Linux per-process GPU share (Windows PDH counters; Linux DRM `fdinfo` + NVML), and top-10 lists. While dormant (no WebSocket viewer, no visible non-HUD compact window, no HTTP API read in the last 30 s, and no metric nearing alert thresholds; `GET /healthz` does not wake it), full process scans stretch to every 30 ticks while updating Vigil's own PID for `Footprint`, waking on the very next tick if a viewer arrives or load rises | Rankings and pressure/link metadata are stable second to second; dormant throttling eliminates idle `/proc` and Win32 process walks |
| Every 15 ticks (`BATTERY_REFRESH_EVERY`) | Battery charge and AC power status (Windows `GetSystemPowerStatus`, Linux `/sys/class/power_supply`, macOS IOKit) | Battery percentages move slowly; desktops return `None` cheaply |
| Every 30 ticks (`DISK_TEMP_REFRESH_EVERY`) | Drive/NVMe temperatures (Linux `hwmon`, Windows `IOCTL_STORAGE_QUERY_PROPERTY` admin-free on NVMe) | Storage temperatures change slowly; avoids per-second storage IOCTLs |
| Every 60 ticks (`DISK_LIST_REFRESH_EVERY`) | Disk list re-scan and Windows active `PhysicalDriveN` slot probe (`PhysicalDrives`) | Mounts and physical disks change rarely; avoids probing 32 empty drive slots every tick |
| Once per `SamplerState` | Logical and physical core counts, CPU model, SMBIOS modules (type, maker, speed, slots), Linux cgroup v2 memory-cap detection (`CgroupMem::detect`); the Windows `cpu-temp` and `gpu` threads (and on Linux with NVIDIA hardware, the `gpu-nvml` thread) start | They don't change while the machine runs; bare-metal Linux pays zero per-tick cgroup syscalls |
| Once per process (`OnceLock`) | PSS support, user, distro, kernel | They survive every rebuild of the state |

[`SamplerState::refresh`](../src/sampler.rs) is where the cadence
decisions live. The cadence constants are at the top of
[sampler.rs](../src/sampler.rs).

Cadences count ticks, and a tick is `ws_push_interval`, so they are seconds
only at the default of 1 s. At 0.1 s processes are scanned every 0.5 s and
the disk list every 6 s; at 3600 s, every 5 hours and every 60 hours. At
0.1 s the every-tick `refresh_cpu_usage` also runs more often than sysinfo's
`MINIMUM_CPU_UPDATE_INTERVAL` (200 ms). On Linux and macOS sysinfo skips a
CPU refresh that comes sooner than that after the last one, so `cpu.usage`
changes only every second or third tick and repeats in between; on Windows
its PDH counter is read every tick. The tick counter is tested before it is
incremented and the seed (below) is tick 0, so all four slow tiers run in the
seed and then every 5, 15, 30 and 60 ticks respectively. The count belongs to the
state, so it carries on through a change of interval.

On Windows the CPU temperature and the GPU are read by threads with a fixed
clock of their own (`POLL_EVERY`, 1 s in both), whatever the tick. The tick
only takes their newest value, so a faster tick repeats a reading and a
slower one skips some.

A subtle point: sysinfo's stored per-disk usage changes only when the list
is re-scanned (every 60 ticks: once a minute at the default interval), and
on Unix it counts root-reserved blocks as used, unlike `df`. So
[`metrics::disk`](../src/metrics/disk.rs) reads usage itself every tick
(`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows) and uses sysinfo's
stored values only as a fallback. The re-scan asks sysinfo for storage only
(`DiskRefreshKind::nothing().with_storage()`), skipping SSD/HDD detection,
which Vigil doesn't use, and sysinfo's per-volume I/O, because
`metrics::disk` reads each volume's counters itself for `disks[].io`. Its
`true` argument drops disks that are no longer listed.

## Tick loop

```rust
// Sampler::start
let mut state = Box::new(SamplerState::new()?);
let first = state.refresh();
json.publish(&first);
readings.send_replace(Arc::new(first));

let handle = tokio::spawn(async move {
    let mut clock = Clock::new(period);
    let mut state = Some(state);
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            ticked = clock.tick() => {
                if !ticked {
                    break; // the Sampler is gone
                }
            }
        }
        let kept = state.take();
        let join = tokio::task::spawn_blocking(
            move || -> anyhow::Result<(Snapshot, Box<SamplerState>)> {
                let mut s = match kept {
                    Some(s) => s,
                    None => Box::new(SamplerState::new()?), // the last tick failed
                };
                let snap = s.refresh();
                Ok((snap, s))
            },
        )
        .await;
        match join {
            Ok(Ok((snapshot, returned))) => {
                state = Some(returned);
                json.publish(&snapshot);
                readings.send_replace(Arc::new(snapshot));
            }
            Ok(Err(e)) => tracing::warn!("sampler state rebuild failed: {e}"),
            Err(e) => tracing::warn!("sampler tick failed, rebuilding state: {e}"),
        }
    }
});
```

[sampler.rs](../src/sampler.rs).

Three things make this work:

- **The state shuttle**: see
  [runtime-semantics.md / Why state is boxed and shuttled](./runtime-semantics.md#why-state-is-boxed-and-shuttled).
- **Steady cadence**: the loop waits on a `Clock`, which wraps a
  `tokio::time::Interval` set to `MissedTickBehavior::Delay`. An
  `Interval` measures from tick to tick, so the refresh's own duration
  doesn't stretch the period. `Delay` means a stalled tick
  (suspend/resume, heavy load) resumes the cadence rather than firing a
  burst. The first real tick comes one period after the loop starts, just
  after the seed. The synchronous seed in
  [`Sampler::start`](../src/sampler.rs) is what makes the first HTTP/WS
  read non-empty. The `Clock` also watches the period, so a new interval
  retimes the loop as it runs (see
  [Changing the interval](#changing-the-interval)).
- **A failed tick rebuilds the state**: `refresh` returns no error, so a
  tick fails only if it panics, which ends the blocking task with a
  `JoinError`. Release builds set `panic = "abort"` in
  [Cargo.toml](../Cargo.toml), so there a panic ends the process and this
  path runs only in debug and test builds. When it runs, the state went
  down with the panicked closure. The next tick builds a fresh
  `SamplerState` inside its `spawn_blocking` call, on the blocking pool,
  and refreshes it there. If building fails, the loop logs "sampler state
  rebuild failed: …" and the tick after tries again. Readers keep the
  previous snapshot, in the `ArcSwap` buffers and the watch channel, until
  a tick succeeds.

The loop ends on `Sampler::stop`, which wakes the `select!` with
`notify_waiters` and then aborts the task, or when the `Sampler` is
dropped: the `Clock` sees the period's sender go, and `tick` returns
`false`.

### The first readings

`Sampler::start` builds the state and runs one `refresh` synchronously on
the calling thread (the runtime thread), and publishes it to both outputs
before the task is spawned. Without it the buffers would hold their
placeholders (`{}` for `/system` and the WebSocket frame,
`{"interfaces":[],"statistics":{}}` for `/network`) until the first tick.
The seed is tick 0, so both slow tiers run in it. It is not a full reading,
though:

- Rates are 0: `network`, `disk_io` and every readable `disks[].io` (which is
  there, with four zeros), as there is no earlier reading to take a
  difference from.
- `cpu.usage` isn't a reading of now. On Linux and macOS sysinfo skips the
  seed's CPU refresh, as it normally comes within
  `MINIMUM_CPU_UPDATE_INTERVAL` (200 ms) of the constructor's, so the seed
  shows the constructor's figure: the average since boot. On Windows it is
  PDH's figure over the short span since the constructor's sample. The
  first tick reads it properly (on Linux and macOS at a tick under 0.2 s,
  the first tick that comes 200 ms or more after the constructor's
  refresh).
- Process CPU% reads 0, or close to it. On Linux each process's CPU time
  since the constructor's refresh, moments earlier, is divided by the
  machine's CPU time since boot, for the reason just given. On Windows the
  seed's scan normally comes within 200 ms of the constructor's, so
  sysinfo leaves every figure at 0 and tick 5's scan is each process's
  second (see Process below). The next scan is at tick 5.
- On Windows, `cpu.temp` reads 0 unless the `cpu-temp` thread, started a
  moment earlier, has already finished its first poll (its value starts as
  NaN). `gpu` is `null` until the `gpu` thread has its second counter
  sample, about a second later. On Linux, Intel `i915`/`xe` GT idle-residency
  utilisation reads `0` on the seed tick while establishing its baseline, and
  NVIDIA cards appear once the `gpu-nvml` thread finishes its first poll. On
  macOS, `libIOReport` GPU package power (`gpu.power_watts`) and P-state
  active-residency fallback require a second tick to establish their delta
  baseline. On both Windows and Linux, per-process `gpu` fields and
  `processes_by_gpu` stay missing until the first scan after a baseline
  exists (tick 5 at the default interval).

The same holds for the first snapshot from the new `SamplerState` built
after a failed tick.

## Changing the interval

`Sampler::set_interval` is called from `Supervisor::adopt`, which runs on
every Apply from Settings (unless moving to a new address or port fails
first) and on every Restart (which reads the settings file again). It
clamps the new value with `tick_interval` and puts it in `period`, a
`watch` channel, passing it on only when it differs from the current one
(`send_if_modified`), so a Restart with the interval unchanged changes
nothing. It can't fail, and it works whether the loop is running or not:
a value set while the sampler is stopped is the one `start` begins at.

The running loop's `Clock` takes the new period on its way to the next
tick (`next_tick`). That tick comes one new period after the last one, or
at once if that time has already passed: never a wait for the old period
to run out, and never a burst of the ticks a shorter period would have
had. Going from 3600 s to 1 s ten minutes after a tick gives a tick at
once, then one a second; going from 1 s to 5 s just after a tick gives the
next tick 5 s after it.

Nothing else changes. The `SamplerState` is kept, with its sysinfo
handles, its Windows threads and its last counters, so the next tick's
rates are real readings over the time since the last tick, and `tick`
carries on, so the process scan and the disk re-scan keep their place in
the count. Nothing is published at the moment of the change: the next
snapshot comes with the next tick. `Supervisor::adopt` then copies the
interval into `push_interval_ms`, which each WebSocket session reads before
every frame, so a session's frames follow the new rate once its current
wait is over.

## Snapshot publishing

Each tick wraps the `Snapshot` in an `Arc` and publishes it in three places:

1. **[`CachedJson::publish`](../src/sampler.rs)** stores the `Arc<Snapshot>`
   with a monotonically increasing generation number, without running
   `serde_json` eagerly. The three views ([snapshot.rs](../src/snapshot.rs))
   — `http_system`, `ws_system` and `network` — are borrowed projections over
   that `Snapshot` and are serialised lazily the first time a reader asks for
   each view in that generation. Every subsequent reader in the same
   generation gets a lock-free `Bytes::clone` (a refcount bump). When no
   browsers or remote dashboards are connected, zero JSON serialisation runs
   per tick. A serde error is logged and the previous cached buffer is kept.
2. **[`HistoryStore::record`](../src/history.rs)** appends the tick's scalar
   metrics (timestamp, CPU, GPU, memory, machine-wide and per-mount disk
   I/O, network RX/TX) to a fixed-capacity 900-sample in-memory ring buffer
   (15 minutes at the default 1 s tick, zero disk writes). Tick 0 (the
   synchronous start-up seed, whose rate fields are still zero) is omitted so
   history series do not begin with an artificial drop. `GET /history` slices
   this ring on demand, and the Windows compact window seeds its 60-sample
   sparklines from it on open.
3. **`readings.send_replace(shared)`** puts the `Arc<Snapshot>` in a
   `tokio::sync::watch` channel for the compact window, which reads the
   values directly without JSON. `Sampler::readings` (Windows only) subscribes
   to it, and `main` hands that receiver (along with `Arc<HistoryStore>`) to
   `compact::Feed` in tray mode.

Each refresh also times itself with `std::time::Instant::now()` and updates
lock-free atomics in `SamplerStats` (`last_tick_ms`, EMA `avg_tick_ms`, and
monotonic `last_tick_mono_ms_plus_one` used by `is_healthy` for `GET /healthz`
and Linux `systemd` watchdog pings). Every 5-tick slow mark reads Vigil's own
PID (via full scan when active, or targeted single-PID refresh when dormant)
for `rss_mib` and whole-machine `cpu_percent` (using `accumulated_cpu_time()`
deltas). `Panel::status()` and `GET /control/status` expose these figures as
`footprint`, shown in Settings → About.

## Per-metric collectors

Each lives in [metrics/](../src/metrics/). They come in three kinds:

- **Functions called each tick** over the refreshed sysinfo handles, plus
  the previous reading a rate needs (`DiskIoPrev`, `VolumeIoPrev`,
  `NetIoPrev`, held in `SamplerState`), plus OS reads sysinfo doesn't cover:
  disk usage and I/O counters, the Windows filter-interface list, Linux
  drop counters and thermal zones, the load average. CPU, memory, disk,
  network and platform are of this kind. The process lists are too, but
  run only on the slow tier.
- **Readers with state of their own**, held in `SamplerState`:
  `gpu::Reader` (a background thread on Windows; on Linux it reads sysfs
  on the tick and remembers the chosen card's name) and, on Windows, the
  CPU temperature thread inside `Sensors`. The tick only takes the threads'
  newest values.
- **Values read once**: per `SamplerState` (core count, CPU model, SMBIOS
  modules), or per process in `OnceLock`s (PSS support, user, distro,
  kernel).

### CPU ([metrics/cpu.rs](../src/metrics/cpu.rs))

- `usage`: `global_cpu_usage()` from sysinfo, rounded to 2 decimals.
- `per_core`: logical-core usage percentages from `sys.cpus()` (already refreshed by `refresh_cpu_usage()`), rounded to 1 decimal.
- `freq`: mean of the per-core frequencies in MHz, leaving out zeros.
  Refreshed only on the slow tier, so it can be up to 4 ticks old.
- `cores`: logical CPUs (`sys.cpus().len()`), read when the state is built.
- `physical_cores`: physical CPU core count (`System::physical_core_count()`),
  read when the state is built and omitted when unavailable.
- `temp_source`: name of the active CPU thermal source (`"HWiNFO"`,
  `"MSI Afterburner"`, `"LibreHardwareMonitor"`, `"OpenHardwareMonitor"`,
  `"ACPI Thermal Zone"`, `"hwmon"`, `"Thermal Zone"`, or `"SMC/IOHID"` on
  macOS), omitted when `temp` is `0`.
- `temp` on Unix: sysinfo's `Components`, refreshed every tick. It takes
  the first component, in sysinfo's own order, that has a plausible
  reading (finite and 5–125 °C) and whose label contains "package",
  "tctl", "tdie" or "cpu" (case-insensitive). The four words are not
  ranked against each other: a "cpu" sensor listed before a "package"
  one wins. Failing that, it takes the first plausible reading of any
  component, which may be a disk, graphics or ACPI sensor. On Linux
  only, if no component has a plausible reading (or `Components`
  couldn't be built), it reads the first
  `/sys/class/thermal/thermal_zone*`, in directory order, whose `type` is
  `x86_pkg_temp`, `cpu-thermal`, `cpu_thermal` or `soc_thermal` and
  whose reading is 5–125 °C. macOS has no further fallback. Rounded to
  0.1 °C, and `0` with no source.
- `temp` on Windows: see below.
- `load`: `[1m, 5m, 15m]` via `libc::getloadavg(3)` for full kernel
  precision (sysinfo's `/proc/loadavg` parser truncates to 2 decimals).
  `null` if it doesn't return all three, and always `null` on Windows,
  which has no load average.
- `name`: the model, tidied from the first logical CPU's brand string when
  the state is built ("" if sysinfo lists no CPUs). `without_marks` drops
  (R), (r), (TM), (tm), (C), ® and ™ and collapses spaces. Then everything
  from the first " @ ", and from the first " with ", is cut, as are
  "<Nth> Gen" pairs, the words CPU, Processor and APU in any case, and any
  word ending "-Core". "11th Gen Intel(R) Core(TM) i7-11700 @ 2.50GHz"
  becomes "Intel Core i7-11700", "AMD Ryzen 5 5600G with Radeon Graphics"
  becomes "AMD Ryzen 5 5600G", and "AMD FX(tm)-8350 Eight-Core Processor"
  becomes "AMD FX-8350".

**CPU temperature on Windows.** Windows has no driverless API for the CPU's
own sensor, so sysinfo's `component` feature is enabled for Unix only and
[temp_windows.rs](../src/metrics/temp_windows.rs) runs a thread named
`cpu-temp` instead. It polls once a second (`POLL_EVERY`), whatever the
tick, and stores the reading as `f64` bits in an `AtomicU64`, NaN for none,
which the tick loads. Each poll takes the first of:

1. HWiNFO's shared memory (`Global\HWiNFO_SENS_SM2`): temperature readings
   only, matched on the sensor's original label, exactly and
   case-insensitively, in this order: CPU Package, CPU (Tctl/Tdie), CPU Die
   (average), CPU (Tdie), CPU (Tctl), Core Max, CPU.
2. MSI Afterburner's shared memory (`MAHMSharedMemory`): the "CPU
   temperature" entry, else the hottest per-core entry (source id `0x80`,
   read only from version 2.0 layouts).
3. LibreHardwareMonitor's, then OpenHardwareMonitor's, WMI namespace:
   sensors under a CPU node (an identifier containing `cpu/`), in the order
   CPU Package, Core (Tctl/Tdie), Core (Tdie), Core (Tctl), Core Max, Core
   Average, else the hottest of them. While neither namespace reports a CPU
   temperature it tries again at most every 30 s (`WMI_RETRY_EVERY`). Both
   a failed query and an empty answer (a namespace left behind after its
   app exited) drop the connection so the monitor doesn't stay stuck on a
   dead namespace.
4. The "Thermal Zone Information" PDH counters: High Precision Temperature
   (tenths of a kelvin), or Temperature (whole kelvins) where that is
   missing. If opening fails (for example right after boot) or sampling
   fails three times in a row (`ZONES_REOPEN_AFTER`), opening is tried
   again every 30 s (`ZONES_RETRY_EVERY`). A zone counts only once its
   value has moved by 0.05 K or more since the thread started, because many
   desktops report a fixed placeholder. Among live zones one named for the
   CPU wins, else the hottest. Zones are sampled on every poll even while
   an app wins, so a live zone is already known when the app exits.

Every source must give a finite reading of 5–125 °C. HWiNFO's and
Afterburner's are converted from °F when the app is set to show it.
Shared memory is opened, copied (at most 16 MiB) and closed on each poll,
so an app that restarts is found again. The parsers are pure functions in
[temp_parse.rs](../src/metrics/temp_parse.rs). The thread logs at INFO
whenever the source changes, including to none. The line names the
source ("CPU temperature: reading from HWiNFO"), and for WMI the app
whose namespace answered, so a switch between LibreHardwareMonitor and
OpenHardwareMonitor is logged too. With no source the value is `0`, as on
psutil. If the thread can't be started, a warning is logged and `temp`
stays `0`.

### GPU ([metrics/gpu.rs](../src/metrics/gpu.rs))

`Snapshot::gpu` is the primary card (the one with the most dedicated memory), or
`None` (serialised as `null`) when no card can be read. `Snapshot::gpus` lists
every readable card in priority order (primary first) and is omitted from JSON
when empty. `gpu::memory` turns byte counts into GiB, clamps `used` to `total`
where known, and gives a `percent` of 0 where unknown.

- **Windows** ([gpu_windows.rs](../src/metrics/gpu_windows.rs)): a `gpu`
  thread polls PDH `GPU Engine(*)\Utilization Percentage` and `GPU Adapter
  Memory(*)\{Dedicated,Shared} Usage` once a second alongside periodic
  `D3DKMT` adapter enumeration (`LOOK_EVERY = 30`). Every rendering adapter is
  ordered by dedicated memory descending (`gpu_counters::ordered`) and sampled
  in one pass (`D3DKMT_ADAPTER_PERFDATA` yields both temperature and `FanRPM`
  with zero extra calls); laptop `HybridDiscrete` adapters are left asleep
  (temperature and fan RPM are queried only when their engines report > 0%
  usage).
- **Linux** ([gpu_linux.rs](../src/metrics/gpu_linux.rs),
  [gpu_nvidia_linux.rs](../src/metrics/gpu_nvidia_linux.rs)): reads every
  `/sys/class/drm/card<N>/device` exposing `gpu_busy_percent` (`amdgpu`) or
  Intel `i915` / `xe` GT idle-residency counters (`gt/gt*/rc6_residency_ms`,
  legacy `power/rc6_residency_ms`, or `device/tile*/gt*/gtidle/idle_residency_ms`,
  plus fallback telemetry when RC6 is disabled), reading discrete VRAM
  (`mem_info_vram_*` / `lmem_*_bytes` / `tile*/physical_vram_size_bytes`) and `hwmon` temperature (`temp*_input`),
  board power (`power1_average`/`power1_input` or `energy1_input` microjoule
  deltas) and fan speed (`fan1_input`), skipping reads and clearing deltas on
  runtime-suspended cards (`power/runtime_status == "suspended"`). When an
  NVIDIA PCI vendor (`0x10de`) is present, a dedicated `gpu-nvml` thread
  dynamically loads `libnvidia-ml.so.1` via `dlopen` (zero compile-time CUDA
  dependency), reads utilisation, temperature, VRAM, board power
  (`nvmlDeviceGetPowerUsage`), and per-process utilisation
  (`nvmlDeviceGetProcessUtilization`), checking each card's sysfs
  `runtime_status` before querying NVML so sleeping laptop dGPUs stay asleep.
  DRM and NVML cards are merged and sorted by total VRAM descending.
- **macOS** ([gpu_macos.rs](../src/metrics/gpu_macos.rs)): enumerates
  unprivileged IOKit `IOAccelerator` entries (`AGXAccelerator` on Apple
  Silicon; AMD/Intel accelerators on Intel Macs) for model name,
  `PerformanceStatistics` utilisation, temperature (`Temperature(C)` on
  AMD/Intel), and discrete VRAM or Apple Silicon unified memory (`In use
  system memory` / `Alloc system memory` against `hw.memsize`). On Apple
  Silicon, lazily resolves `/usr/lib/libIOReport.dylib` via `dlopen` (zero
  private link-time dependency) for GPU package power (`Energy Model` / `GPU
  Energy`) and P-state active-residency fallback (`GPU Stats` / `GPUPH`), and
  queries `IOHIDEventSystemClient` via `dlsym(RTLD_DEFAULT, ...)` for GPU die
  temperature sensors (`GPU MTR Temp Sensor*` with `PMU tdie` fallback).
  Virtualised/unsupported hosts without telemetry degrade cleanly to `null`.
- **Elsewhere** there is no reader, `gpu` is `null`, and `gpus` is omitted.

On Windows and Linux the GPU reader also supplies per-process usage by pid
for the sampler's slow process scan (see Process below): Windows reads its
"GPU Engine" counters, while Linux merges DRM `fdinfo` (`amdgpu`, `i915`,
`xe`, scanned only on process-scan ticks while an awake DRM card exists)
with NVML `nvmlDeviceGetProcessUtilization`.

### Memory ([metrics/mem.rs](../src/metrics/mem.rs) & [metrics/cgroup.rs](../src/metrics/cgroup.rs))

On bare metal (and containers without a finite memory cap below host RAM),
`used` is `total - available` and `free` is `available`
(`sys.available_memory()`), so `used + free == total` in bytes. On Linux inside
a memory-limited cgroup v2 container, `CgroupMem::detect` detects
`/sys/fs/cgroup/memory.max < host_total` once at startup (bare metal returns
`None` and pays zero per-tick syscalls) and each tick reads `memory.current`
and `inactive_file` from `memory.stat` to compute working-set `total` and
`available` matching Docker and Kubernetes. Each is then converted to GiB and
rounded to 2 decimals on its own, so the payload's sum can be 0.01 off.
`percent` is worked out from the bytes and rounded to 1 decimal. `swap_total`,
`swap_used` and `swap_percent` are read from `sys.total_swap()` and
`sys.used_swap()` during the same `refresh_memory()` call with zero extra
syscalls (`0.0` when swap is absent).

`type`, `manufacturer`, `speed_mts`, `slots_used` and `slots_total` describe
the modules fitted. They come from the firmware's SMBIOS table
([smbios.rs](../src/metrics/smbios.rs)), read and parsed when the sampler's
state is built: `GetSystemFirmwareTable` on Windows (dropping the 8-byte header
Windows puts before the table), `/sys/firmware/dmi/tables/DMI` on Linux (root
only). macOS has no table. Every Type 17 record counts towards `slots_total`;
populated records with a non-zero size count towards `slots_used` and
contribute their kind, maker and configured memory speed (`speed_mts`). The kinds recognised are DDR to DDR5 and LPDDR to
LPDDR5; others are left out. Distinct kinds are joined with " / " and
distinct makers with ", ", in table order. A maker that is blank, is
"Unknown", "Undefined", "Not Specified", "Not Available", "None",
"No DIMM" or "To Be Filled By O.E.M." in any case, begins "Manufacturer",
or is all zeros counts as none. The usual JEDEC numbers are turned into
names (Samsung, SK Hynix, Micron, Kingston, Corsair, G.Skill, ADATA, Team
Group, Crucial), and other numbers are shown as they are. Parsing stops at
the first malformed or cut-short record. Where the table can't be read both
fields are empty strings.

### Disk ([metrics/disk.rs](../src/metrics/disk.rs))

- [`collect_root`](../src/metrics/disk.rs) — the primary partition: the
  first disk in sysinfo's list mounted at `/` on Unix, or at
  `%SystemDrive%` (normally `C:\`, compared without case or trailing
  backslash) on Windows. Failing that, the first disk listed, and zeros if
  there is none. It searches sysinfo's whole list, so on Linux it can be a
  mount that `collect_all` filters out, such as an `overlay` root in a
  container; `disks[0]` is then not the primary.
- [`collect_all`](../src/metrics/disk.rs) — one entry per mount point.
  On Linux sysinfo itself already leaves out `tmpfs`, `squashfs`,
  `iso9660`, network filesystems (`nfs`, `nfs4`, `cifs`, `autofs`), kernel
  pseudo-filesystems and mounts under `/sys`, `/proc` and `/run` (except
  `/run/media`). Vigil then drops entries whose device doesn't start with
  `/` or whose filesystem is marked `nodev` in `/proc/filesystems`, plus
  `fuse.snapfuse`, which that file doesn't list. On Windows sysinfo lists
  fixed and removable volumes, one entry for each mount path, drive
  letters and folder mounts alike; `device` is the mount point (`C:\`),
  as psutil reports it, because sysinfo's `name()` there is the volume
  label, which is sent as `label`. On macOS, `device` is read from `statfs(2)`
  (`f_mntfromname`, such as `/dev/disk3s1s1` or an APFS snapshot mount) while
  sysinfo's Finder volume name is sent as `label`. The primary partition is put
  first, and the rest keep sysinfo's order.
- Each listed partition also gets its own reads and writes (`io`), as a
  delta of that partition's counters between ticks
  ([`VolumeIoPrev`](../src/metrics/disk.rs) holds the last ones). On
  Linux they are the partition's own row of `/proc/diskstats`, found by
  following the mounted device to the kernel's name for it
  (`/dev/mapper/vg-root` is `dm-0`). On Windows they come from
  `IOCTL_DISK_PERFORMANCE` on the volume (`\\.\C:`), opened afresh each
  tick with no access rights, so nothing is held open that would get in
  the way of ejecting a drive. On macOS they come from the backing
  physical `IOBlockStorageDriver` service via IOKit (following APFS
  synthesised containers such as `disk3` up the `IOService` tree to their
  physical drive and caching that mapping in `VolumeIoPrev`). A volume
  seen for the first time gets `io` with four zeros. A volume mounted in
  a folder rather than at a drive letter has no `io`, nor does one whose
  counters can't be read.
- Usage per mount: `statvfs` on Unix, with `df` arithmetic:
  `used = (f_blocks - f_bfree) × f_frsize` and `free = f_bavail × f_frsize`,
  so root-reserved blocks count as neither used nor free and drop out of
  the percentage. `GetDiskFreeSpaceExW` on Windows: `used = total -
  total_free`, `free` = available to the caller, which honours quotas.
  `percent` is `used / (used + free)` on both. If the call fails, the
  figures fall back to sysinfo's stored total and available space from the
  last re-scan, which count reserved blocks as used.
- [`collect_io`](../src/metrics/disk.rs) — bytes/sec, IOPS, saturation
  (`busy_percent`), mean completion latency (`avg_await_ms`), and in-flight
  queue depth (`queue_depth`) for the whole machine, all derived from the exact
  same counters with zero extra syscalls. On Linux from `/proc/diskstats`
  (fields 11–14: `io_in_progress`, `io_ticks`, read/write `time_ms`), summing
  the rows named in `/sys/block` (except `loop*` and `ram*`) and taking the
  busiest physical disk's `busy_percent`. Sectors are 512 bytes regardless of
  physical sector size — see kernel docs. On Windows from
  `IOCTL_DISK_PERFORMANCE` (`ReadTime`, `WriteTime`, `IdleTime`, `QueueDepth`)
  on active `\\.\PhysicalDriveN` slots cached in `PhysicalDrives` (re-probed
  every 60 ticks alongside the mount list rather than probing all 32 slots on
  every tick), which works without admin. On macOS from unprivileged IOKit
  `IOBlockStorageDriver` `"Statistics"` dictionaries keyed by
  `IORegistryEntryGetRegistryEntryID` (avoiding APFS container/snapshot
  double-counting), yielding bytes/sec, IOPS, and `avg_await_ms` from
  nanosecond read/write totals while omitting `busy_percent` and
  `queue_depth`. Zeros (and omitted optional saturation/latency fields)
  where nothing answers.

Every rate is the counters' increase over the measured time since the last
reading, rounded to whole numbers; counters that went backwards count as
nothing, and the first reading is 0.

Disks join and leave sysinfo's list only at the re-scan, so a drive
plugged in appears in `disks[]` up to 60 ticks later, and one removed stays
listed until then. On Windows the removed drive's usage falls back to
sysinfo's last stored values and it loses `io`. On Linux it loses `io` once
its device or `/proc/diskstats` row is gone, but `statvfs` on its old mount
point succeeds while that directory exists, and then reports the
filesystem that holds it. The machine-wide `disk_io` doesn't wait for the
re-scan.

### Network ([metrics/net.rs](../src/metrics/net.rs))

- [`inspect_interfaces`](../src/metrics/net.rs) — on Windows, a single
  `GetIfTable2` call per tick collects both NDIS filter interfaces to hide
  (`FilterInterface` flag) and each real adapter's `InDiscards`,
  `OutDiscards`, and active link speed (`TransmitLinkSpeed`/`ReceiveLinkSpeed`
  when `OperStatus == IfOperStatusUp`) at zero extra syscall cost. On macOS,
  one unprivileged `sysctl` `NET_RT_IFLIST2` pass reads `if_msghdr2` /
  `if_data64` entries for input/output queue drops (`ifi_iqdrops`,
  `ifm_snd_drops`) and active 64-bit link speeds (`ifi_baudrate` when
  `IFF_UP | IFF_RUNNING`).
- [`collect_rates`](../src/metrics/net.rs) — computes both the aggregate
  non-loopback throughput (`network`) and each adapter's own live `rx/tx`
  bytes/sec in one pass over `Networks`. New or reconnecting adapters count
  from their second reading so reconnects never spike.
- [`statistics_and_live`](../src/metrics/net.rs) — builds both `/network`'s
  `statistics` map (including loopback, with live rates, link speeds, and
  Linux `/proc/net/dev`, Windows `GetIfTable2` or macOS `NET_RT_IFLIST2` drops)
  and the non-loopback `network_interfaces[]` summary for `/system` and
  WebSocket frames. Linux NIC link speeds are cached every 5 ticks via
  `read_linux_speeds`.
- [`interface_names`](../src/metrics/net.rs) — sorted name list for the
  `/network` payload, loopback included, in the same order as `statistics`.

### Pressure ([metrics/pressure.rs](../src/metrics/pressure.rs)) & Battery ([metrics/battery.rs](../src/metrics/battery.rs))

- **Pressure (Linux PSI)**: reads `/proc/pressure/{cpu,memory,io}` every 5 ticks
  for `avg10` stall percentages (`None` outside Linux or without kernel PSI).
- **Battery**: reads system battery level, charging state, AC status, and
  remaining time every 15 ticks via `GetSystemPowerStatus` (Windows),
  `/sys/class/power_supply` (Linux, skipping peripheral `scope == Device`
  batteries), or IOKit `IOPSCopyPowerSourcesInfo` (macOS). Returns `None` on
  desktops with no battery.
- **Drive temperatures ([metrics/disk.rs](../src/metrics/disk.rs))**:
  `collect_temps` refreshes every 30 ticks via `/sys/block/*/device/hwmon` on
  Linux and admin-free `IOCTL_STORAGE_QUERY_PROPERTY`
  (`StorageDeviceTemperatureProperty`) on Windows (mapped via
  `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` and parsed safely by byte offset).

### Process ([metrics/process.rs](../src/metrics/process.rs))

The most subtle collector. It runs only on the slow tier, after
`refresh_cpu_frequency`, `users.refresh()` and a full process refresh that
also drops processes that have exited. Processes are grouped by name
(sysinfo's `name()`, which is the kernel's `comm` on Linux, or "unknown"
when empty); a group's `username` is its members' distinct owners, sorted
and joined with ", ". Two algorithms for the memory list, depending on PSS
availability:

**RSS path** (whenever the PSS probe below says no, and always outside
Linux): aggregate by process name using `Process::memory()` (RSS; the
working set on Windows), sort descending, take top 10.

**PSS path** (when the probe finds `/proc/<pid>/smaps_rollup` readable,
which in practice means running as root): PSS reads are a file read per
process — hundreds per slow tick on a busy host would be expensive.
Instead we use a **streaming top-N** algorithm
([process.rs](../src/metrics/process.rs)):

1. Walk RSS-aggregated entries in descending order.
2. For each, compute PSS by summing per-pid `smaps_rollup` reads.
3. Maintain the running top-N by PSS, sorted descending.
4. Stop when the next candidate's RSS no longer exceeds the smallest PSS in
   the running top-N. Since PSS ≤ RSS and entries are RSS-descending, no
   later entry can break in.

This typically examines ~10–20 name groups instead of every process, at
one `smaps_rollup` read per member pid. A member whose file can't be read
(it exited mid-scan, or reading is denied) counts its RSS instead, so a
group reported as "pss" can mix the two.

PSS detection ([`detect_pss`](../src/metrics/process.rs)) runs once, on
the first scan, and is cached in a `OnceLock` for the life of the process.
It walks the other userland processes' pids in ascending order, skipping
our own (always readable, so it would prove nothing) and skipping kernel
threads (whose `smaps_rollup` is empty even for root): the first readable
`smaps_rollup` means PSS, and the first unreadable one whose `/proc/<pid>`
still exists means RSS (a process that has exited in between is skipped).
The ascending order matches psutil's `/proc` listdir order — without it,
sysinfo's hash-ordered iteration could land on a same-uid process first
and mis-detect support. The lowest other pid is
normally 1, which belongs to root, so a same-uid process never decides it:
in practice the PSS path runs only when Vigil runs as root.

Threads are filtered via `proc_.thread_kind().is_some()`
([process.rs](../src/metrics/process.rs)). On Linux that covers userland
threads and kernel threads alike. Without the filter, multi-threaded
processes would double-count RSS and the top-N would be polluted with
thread names like `tokio-runtime-w`. It also means kernel threads such as
`kworker` and `ksoftirqd` never appear in any list, however busy. Outside
Linux sysinfo reports no thread kind, so the filter does nothing there. On
Windows pid 0 ("System Idle Process") is skipped too: its CPU% is every
core's idle time, so it would top `processes_by_cpu` on any machine that
isn't busy.

`processes_by_cpu` (`collect_top_cpu`) sums each group's CPU% (100 is one
whole core), sorts and keeps ten; no streaming bound applies, as CPU% has
no cheap upper bound. The same per-process figures make the `cpu` of the
memory and GPU lists. On Windows and macOS sysinfo measures a process's
CPU% between two process refreshes, so the figure covers the span since the
previous scan, 5 ticks. On Linux it divides the process's CPU time since
the previous scan by the machine's CPU time between the last two CPU
refreshes. That is only the last tick, because the tick's own
`refresh_cpu_usage` has just run and sysinfo skips its own CPU refresh
within `MINIMUM_CPU_UPDATE_INTERVAL` (200 ms) of it. So on Linux the
figures read about `PROCESS_SCAN_EVERY` (5) times the real share (less at
a tick under 0.2 s, where CPU refreshes are skipped too), held to 100 times
the core count for each process. On Linux and Windows a process reads 0 at
its first scan. On Windows sysinfo doesn't keep that first reading, as it
comes within 200 ms of the process being listed, so the second divides the
process's CPU time since it started by the machine's since boot: close to
0 unless it has run since boot. The 5-tick figure starts at its third scan.

The CPU list's `mem` uses the same accounting as the memory list, reading
PSS again for the members of its own ten groups where PSS is on, so a
process in both lists shows one figure.

The representative `pid` is the lowest pid in the group for the memory
and GPU lists, which is stable from scan to scan, and the busiest member
for the CPU list, which follows the load. Ties there go to the lower pid,
so an idle group doesn't flip between members.

Where the GPU reader can tell usage apart by process (Windows and Linux),
every entry of all three lists gets a `gpu` field: the sum of its members'
figures, each a process's busiest engine on any card (integrated graphics
included), held to 100 and rounded to 2 decimals. A member the counters
don't list counts 0, so the field reads 0 rather than going missing. On
Windows the figures are the GPU thread's newest sample at the time of the
scan; on Linux they combine DRM `fdinfo` deltas (for `amdgpu`, `i915` and
`xe`, scanned only on the slow process-scan cadence while an awake DRM card
is present) with the `gpu-nvml` thread's latest `nvmlDeviceGetProcessUtilization`
readings. Elsewhere the field is left out of the payload altogether, so the
dashboards know not to show the column. It is also missing until the reader's
first by-process reading (see [The first readings](#the-first-readings)), and
whenever no per-process GPU source is available.

On Windows and Linux the scan also makes a third list, `processes_by_gpu`: the ten
groups using the card most (`collect_top_gpu`). Few programs use the card
at all, so ties, which are mostly at zero, go to the busiest on the
processor and then by name, and the list is ten long wherever there are at
least ten process names. It is empty, and so left out of the payload, whenever
there is no by-process reading. It is what the GPU heading of the compact
process list sorts by, in the window and in the web page alike. Where it
is missing, the web page shows that heading as plain text rather than a
button, and the window keeps the CPU order when it is pressed.

The `processes_metric` string ("pss" or "rss") says which accounting
produced the `mem` figures. PSS divides shared pages among the processes
that map them, so it is at most RSS and often well below it for processes
heavy in shared libraries. It is there for API clients: neither the web
dashboard nor the compact window reads it.

### Platform ([metrics/platform.rs](../src/metrics/platform.rs))

- `user`: `whoami::username()`, the process's effective user (empty if it
  can't be read), cached in a `OnceLock`.
- `distro`: `/etc/os-release`'s `PRETTY_NAME`, then `NAME`, on Linux;
  otherwise, or if neither is there, `System::long_os_version()` ("Windows
  11 Pro", "macOS 15.1 Sequoia"), then `System::name()`, then "unknown".
  Cached.
- `kernel`: `System::kernel_version()`: the `uname(2)` release on Linux,
  the build number from the registry on Windows, empty on error. Cached, as
  it can't change while the process runs.
- `uptime`: human-readable string built by
  [`format_uptime`](../src/metrics/platform.rs) on every tick ("2 days,
  2 hrs, 2 mins"). Only non-zero components appear, singulars/plurals are
  correct, and it is empty when the uptime reads 0.

## Snapshot wire formats

[`Snapshot`](../src/snapshot.rs) is the rich internal model; it doesn't
derive `Serialize` itself. The three on-the-wire shapes are *projections* —
borrowed views constructed via inherent methods:

- [`http_view()`](../src/snapshot.rs) → `/system` payload.
- [`ws_view()`](../src/snapshot.rs) → WebSocket frame. Differs
  from the HTTP view: no `user`, no `platform`; `uptime` is
  top-level instead of nested.
- [`network_view()`](../src/snapshot.rs) → `/network` payload.

The per-endpoint shapes come from the original Python collector and are
kept for the clients written against it. Fields added since (`usage_thresholds`,
`temp_thresholds`, `cpu.name`,
`cpu.physical_cores`, `cpu.temp_source`, `cpu.per_core`, `gpu`, `gpus`,
`gpu.power_watts`, `gpu.fan_rpm`, `mem.type`, `mem.manufacturer`,
`mem.speed_mts`, `mem.slots_used`, `mem.slots_total`, `mem.swap_*`,
`disks[].label`, `disks[].io`, `disks[].temp`, `disk_io.busy_percent`,
`disk_io.avg_await_ms`, `disk_io.queue_depth`, `network_interfaces`,
`pressure`, `battery`, per-process `count` and `gpu`, `processes_by_cpu`,
`processes_by_gpu`) go into both `/system` and the WebSocket frame, which
has also gained `disks`, so neither is byte-for-byte the Python collector's
any more. If you add a field, decide which views need it and update the
matching struct. Keys come out in struct field order.

What is `null` and what is left out:

- `gpu` is always present, `null` where there is no card to read.
- `cpu.load` is `null` where there is no load average.
- `gpus`, `cpu.per_core`, `network_interfaces` and `processes_by_gpu` are
  left out when empty.
- `cpu.physical_cores`, `cpu.temp_source`, `gpu.power_watts`, `gpu.fan_rpm`,
  `mem.speed_mts`, `mem.slots_used`, `mem.slots_total`, `disk_io.busy_percent`,
  `disk_io.avg_await_ms`, `disk_io.queue_depth`, `pressure`, `battery`,
  `count` (when `1`) and `gpu` on a process entry, `io` and `temp` on a
  `disks[]` entry, and `speed_mbps` on network interfaces are left out when
  not known.
- `Mem::kind` goes out as `type`.
- `Cpu::temp` and `Gpu::temp` share a custom serialiser, `serialize_temp`,
  that emits integer `0` when the value is exactly `0.0` and a float
  otherwise, matching psutil's behaviour on platforms without thermal
  sensors. Mixed JSON types is intentional.

Sizes in GiB, `cpu.usage`, `cpu.freq` and the process lists' `mem`, `cpu`
and `gpu` are rounded to 2 decimals; other percentages and temperatures to
1; rates to whole numbers; `/network`'s `mb_*` values not at all.

## Tests

`cargo test` runs these. The tests in [snapshot.rs](../src/snapshot.rs)
pin the temperature and `null`-or-left-out rules above.

| File | Tests | What they check |
|---|---|---|
| [sampler.rs](../src/sampler.rs) | 15 | `tick_interval`'s range; `Clock` period changes and shutdown; `set_interval`; `SamplerDemand` dormant/active wake-up rules; lazy `CachedJson` on-demand serialisation and generation reuse; `SamplerStats` EMA, self-footprint and `is_healthy` staleness window; threshold updates; live sampler retiming |
| [snapshot.rs](../src/snapshot.rs) | 8 | `temp` as integer 0 or float; `gpu` `null` and in both views; `disks` with/without `io` and `temp`; `processes_by_gpu` and per-process `gpu`; optional hardware fields (`gpus`, `per_core`, `swap_*`, `pressure`, `battery`, `network_interfaces`) |
| [metrics/disk.rs](../src/metrics/disk.rs) | 12 | the `df` denominator, empty filesystem, primary mount, `/proc/diskstats` parsing, rates, saturation/await/queue-depth computation, macOS BSD disk names & `IOBlockStorageDriver` await-without-busy counters, drive root to `\\.\C:`, Linux block device stripping & hwmon temp parser; on Windows, volume write counters and `STORAGE_TEMPERATURE_DATA_DESCRIPTOR` byte-offset parser |
| [metrics/cgroup.rs](../src/metrics/cgroup.rs) | 2 | Linux cgroup v2 `memory.max` cap filtering, `inactive_file` parsing, and working-set available calculation |
| [metrics/gpu_counters.rs](../src/metrics/gpu_counters.rs) | 8 | instance names, busiest engine, cap at 100, per-process figures, multi-GPU ordering & primary choice, own or shared memory, unreadable memory |
| [metrics/gpu_linux.rs](../src/metrics/gpu_linux.rs) | 22 (+1 Unix) | made-up `/sys/class/drm`: single and multi-GPU `read_all` ordering, tie breaking, AMD `amdgpu` & Intel `i915`/`xe` idle-residency / `tile*` VRAM / `IntelFallback`, sleeping cards & wake re-seeding, awake `/dev/dri/*` node allow-listing, missing temperature, `hwmon` temp/power/`energy1_input`/fan, `first_plausible`, `pci.ids` naming & deduplication, DRM `fdinfo` parsing/deltas/merge/non-flicker wake-up, plus Unix `/proc/<pid>/fd` symlink scan |
| [metrics/gpu_macos.rs](../src/metrics/gpu_macos.rs) | 4 | Apple Silicon unified-memory & discrete AMD/Intel `IOAccelerator` mapping, virtual-card omission, `CFData` & model tidying, `IOHID` GPU temperature sensor ranking, `IOReport` energy-to-watts & P-state active residency |
| [metrics/gpu_nvidia_linux.rs](../src/metrics/gpu_nvidia_linux.rs) | 5 | PCI display-controller filter, NVML PCI bus ID normalisation, temperature & power plausibility, NVML per-process sample aggregation & sentinel filtering |
| [metrics/gpu_windows.rs](../src/metrics/gpu_windows.rs) | 3 | smoke test listing real cards and reading twice, memory counter retry, driver-reset counter recovery (`EngineHealth`); Windows only |
| [metrics/temp_windows.rs](../src/metrics/temp_windows.rs) | 2 | WMI namespace naming and empty-namespace fallback/backoff; Windows only |
| [metrics/net.rs](../src/metrics/net.rs) | 6 | aggregate & per-interface rates (including loopback separation), reconnecting/departing/resetting adapters, Windows, Linux & macOS link speed and drop flag parsing |
| [metrics/mem.rs](../src/metrics/mem.rs) | 1 | swap/pagefile GiB conversion and percentage clamping |
| [metrics/pressure.rs](../src/metrics/pressure.rs) | 2 | Linux `/proc/pressure/{cpu,memory,io}` parsing and missing-file fallback |
| [metrics/battery.rs](../src/metrics/battery.rs) | 2 | Windows `SYSTEM_POWER_STATUS` mapping (including desktop omission & unknown AC) and Linux sysfs batteries, UPS, signed currents & peripheral filtering |
| [metrics/gpu.rs](../src/metrics/gpu.rs) | 1 | video memory in GiB |
| [metrics/temp_parse.rs](../src/metrics/temp_parse.rs) | 14 | HWiNFO (4), Afterburner (3), LibreHardwareMonitor (2), thermal zones (3) and checked overflow/corrupt-header bounds (2) |
| [metrics/smbios.rs](../src/metrics/smbios.rs) | 6 | kinds, makers, configured speed (MT/s) and DIMM slot counts, mixed modules, blanks (including `"0x0000"`), cut-short or garbled tables, JEDEC numbers |
| [metrics/cpu.rs](../src/metrics/cpu.rs) | 4 | brand strings tidied into models, per-core sanitisation, Unix component plausibility filtering, thermal-zone parsing |
| [metrics/mod.rs](../src/metrics/mod.rs) | 1 | `without_marks` |
| [metrics/platform.rs](../src/metrics/platform.rs) | 1 | `format_uptime` |
| [metrics/process.rs](../src/metrics/process.rs) | 8 | member-PID selection, deterministic tie-breaking for memory/CPU/GPU lists, `smaps_rollup` PSS parsing, ascending PSS detection (`detect_pss_with`), streaming PSS top-N bound (`rank_top_pss`), empty-system handling, and direct `collect_top` / `collect_top_cpu` / `collect_top_gpu` / `detect_pss` collection on the live host |

`gpu_counters.rs`, `gpu_linux.rs`, `gpu_macos.rs`, `gpu_nvidia_linux.rs` and
`temp_parse.rs` are compiled under `cfg(test)` on every platform, as are the
pure parsers in `disk.rs`, `battery.rs`, `pressure.rs`, `net.rs` and
`process.rs`, so their tests run anywhere. `pdh.rs` has no unit tests.

## Performance budget

The README's [Idle CPU usage](../README.md#idle-cpu-usage) table is the
authoritative reference. In one line: **about 0.23% of one core, regardless
of client count**, because the per-tick work is fixed and a client costs
only a read of a cached buffer: an `ArcSwap` load and a refcount bump per
request or frame, plus a UTF-8 check over the buffer for each WebSocket
frame.

If you change the sampler, run the binary alone for a minute and confirm
the figure hasn't drifted. The dominant term is process scanning (slow
tier); regressions usually come from making something that should be
slow-tier into fast-tier. Besides sysinfo's own refreshes, the fast tier
does this every tick:

- **Linux**: `/proc/diskstats` read twice (once for the per-volume `io`,
  once for `disk_io`), `/proc/filesystems`, `/sys/block` and
  `/proc/net/dev` once each, a `canonicalize` per listed device, a
  `statvfs` per mount (the root twice, once for `disk` and once in
  `disks`), `getloadavg`, and the graphics card's files under
  `/sys/class/drm` (a listing of the cards and a few small reads).
- **Windows**: `CreateFileW` + `IOCTL_DISK_PERFORMANCE` only on the active
  `\\.\PhysicalDriveN` slots cached in `PhysicalDrives` (re-probed every 60
  ticks); an open, `IOCTL_DISK_PERFORMANCE` and close for each drive-letter
  volume; `GetDiskFreeSpaceExW` per volume (the system drive twice); and a
  `GetIfTable2` for the filter-interface list, on top of the one inside
  sysinfo's network refresh.

All of it scales with the tick rate: at a 0.1 s interval it runs ten times
as often as at the default.
