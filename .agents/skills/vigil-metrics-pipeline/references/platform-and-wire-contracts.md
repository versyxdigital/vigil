# Platform, Concurrency & Wire Contracts (`src/metrics/`, `src/sampler.rs`, `src/snapshot.rs`)

Reference details for the `vigil-metrics-pipeline` skill.

## 1. Module & `#[cfg]` Gating Map

| Module | Gate in `src/metrics/mod.rs` | Platform notes & Cargo feature couplings |
|---|---|---|
| `cpu.rs` | Always | Unix: `sysinfo` `"component"` feature + `libc::getloadavg(3)` (`#[cfg(unix)]`). Linux: `/sys/class/thermal` fallback (`#[cfg(target_os = "linux")]`). Windows: `temp_windows::CpuTemp` (`#[cfg(windows)]`; `sysinfo` `"component"` is intentionally omitted on Windows because it uses admin-only WMI). |
| `temp_parse.rs` | `#[cfg(any(windows, test))]` | Pure parsers for HWiNFO (`Global\HWiNFO_SENS_SM2`), MSI Afterburner (`MAHMSharedMemory`), LibreHardwareMonitor/OpenHardwareMonitor WMI sensors, and ACPI Thermal Zone live-movement detection. Tested on every OS. |
| `temp_windows.rs` | `#[cfg(windows)]` | Spawns `"cpu-temp"` OS thread polling every `POLL_EVERY = 1s`. Publishes `f64::to_bits()` (`NaN` = none) into `Arc<AtomicU64>` (`Relaxed`). |
| `gpu.rs` | Always | Platform facade (`gpu_windows::Reader` on Windows, `gpu_linux::Reader` on Linux, ZST elsewhere). `gpu::memory()` is gated `#[cfg(any(windows, target_os = "linux", test))]`. |
| `gpu_counters.rs` | `#[cfg(any(windows, test))]` | Pure Windows GPU counter parsing/aggregation (`OWN_MEMORY_FROM = 512 MiB`, `PLAUSIBLE_C = 5.0..=125.0`). Tested on every OS. |
| `gpu_windows.rs` | `#[cfg(windows)]` | Spawns `"gpu"` OS thread polling PDH (`GPU Engine`, `GPU Adapter Memory`) + `D3DKMT` (`gdi32`, feature `Wdk_Graphics_Direct3D`) every `POLL_EVERY = 1s`, refreshing adapters every `LOOK_EVERY = 30` polls. Publishes `Arc<Mutex<Latest>>`. |
| `gpu_linux.rs` | `#[cfg(target_os = "linux")]` | Reads `/sys/class/drm/card<N>/device` (`amdgpu`) + `pci.ids`. Has injectable `Reader::over(&Path)` tests. |
| `pdh.rs` | `#[cfg(windows)]` | Thin RAII wrapper over `PDH_HQUERY`/`PDH_HCOUNTER` (`!Send`, `!Sync`). Uses `PdhAddEnglishCounterW`. |
| `mem.rs` | Always | `used = total - available`, `free = available` (`sys.available_memory()`, not `free_memory()`), plus `smbios::Modules`. |
| `smbios.rs` | Always | Windows: `GetSystemFirmwareTable("RSMB")` (strips 8-byte header). Linux: `/sys/firmware/dmi/tables/DMI` (root only). Pure `parse(&[u8])` runs and tests everywhere. |
| `disk.rs` | Always | Unix: `statvfs` (`df` arithmetic: `used = (f_blocks - f_bfree) * f_frsize`, `free = f_bavail * f_frsize`, `percent = used / (used + free)`). Windows: `GetDiskFreeSpaceExW` + `IOCTL_DISK_PERFORMANCE` (`\\.\PhysicalDrive0..31` and `\\.\C:`). Linux: `/proc/diskstats` + `/sys/block` + `/proc/filesystems`. `parse_diskstats` (`linux`/`test`) and `volume_device` (`windows`/`test`) test everywhere. |
| `net.rs` | Always | Windows: `GetIfTable2` hides NDIS `FilterInterface` (`1 << 1`) adapters. Linux: `/proc/net/dev` backfills `dropin`/`dropout`. Throughput tracks each interface's delta individually so reappearing adapters (e.g. Wi-Fi reconnect) do not spike. |
| `platform.rs` | Always | `OnceLock` caches for `USER`, `DISTRO` (`/etc/os-release` first on Linux), `KERNEL`; per-tick `format_uptime`. |
| `process.rs` | Always | Slow tier only. Groups by `name()`. Filters threads (`thread_kind().is_some()` on Linux) and PID 0 (`System Idle Process`) on Windows. Streaming top-N PSS algorithm on Linux when `PSS_SUPPORTED` (`OnceLock`) is true, else RSS / working set. |

## 2. Wire Format, Rounding & Presence Contracts

| Fields | Rounding / Type | Missing / Unsupported Behaviour |
|---|---|---|
| `bytes_to_gib` (`mem`, `disk`, `disks[]`, `gpu.mem`), `cpu.usage`, `cpu.freq`, process `mem`/`cpu`/`gpu` | `round2` (2 decimal places) | `0.0` (or omitted for process `gpu`) |
| `mem.percent`, `disk.percent`, `disks[].percent`, `gpu.mem.percent`, Windows `gpu.usage`, `cpu.temp`, `gpu.temp` | `round1` (1 decimal place; Linux `gpu.usage` is integer `0..=100` as `f64`) | `0.0` |
| `cpu.temp`, `gpu.temp` | Custom `serialize_temp`: JSON integer `0` when exactly `0.0`, float otherwise | Exact `0.0` -> JSON `0` (intentional mixed JSON type) |
| `disk_io`, `disks[].io`, `network` throughput | `.round() as u64` (whole integers) | `0` on seed tick, `elapsed <= 0`, rollback, or new interface |
| `cpu.load`, `/network` `mb_sent` / `mb_received` | Unrounded (`f64`) | `cpu.load` is `null` on Windows or `getloadavg` failure |
| `gpu` | `Option<Gpu>` (always present key) | JSON `null` when unreadable |
| `disks[].io`, process `gpu`, `processes_by_gpu` | `#[serde(skip_serializing_if = ...)]` | Key omitted from JSON when `None` / empty |
| `Mem::kind` | `#[serde(rename = "type")]` | `""` when unreadable |
| `WsSystemView` vs `HttpSystemView` | `ws_view` omits `user` and `platform`, promotes `uptime` to top level | Keep both views aligned for shared metric fields |

### `GpuByProcess` (`None` vs `Some(empty)`) Distinction
- `None` (non-Windows, missing GPU Engine counter, or before first sample): omits `gpu` from every process entry and omits `processes_by_gpu` from the JSON payload. Dashboards hide the GPU process column.
- `Some(map)` (even when empty): emits `"gpu": 0.0` on processes with no GPU activity and populates `processes_by_gpu` (ties broken by CPU% then name).

## 3. Background Thread (`Weak`) Lifecycle Pattern

```rust
// Inside spawned OS thread ("cpu-temp", "gpu"):
loop {
    let Some(out) = latest.upgrade() else {
        return; // Owner SamplerState was dropped.
    };
    // ... perform poll and store into `out` ...
    drop(out); // CRITICAL: drop strong Arc BEFORE sleeping!
    std::thread::sleep(POLL_EVERY);
}
```

- Never hold the upgraded `Arc` across `sleep()`, or dropping `SamplerState` will not release the strong count on time.
- If `std::thread::Builder::spawn` fails, log `tracing::warn!` and degrade cleanly to neutral/missing readings.

## 4. `unsafe` & OS API Guardrails

- **Shared memory (`temp_windows.rs` + `temp_parse.rs`)**: `OpenFileMappingW` returns `NULL` on failure (not `INVALID_HANDLE_VALUE`). Cap `VirtualQuery` `RegionSize` at `MAX_SHARED_MEMORY` (16 MiB). Treat every copied byte as potentially torn/corrupt: always use `checked_add`/`checked_mul` and `.get(..)`.
- **Disk IOCTLs (`disk.rs`)**: Open volumes/drives with `dwDesiredAccess = 0` (`FILE_SHARE_READ | FILE_SHARE_WRITE`) so no admin rights are required and removable drives are not locked; always `CloseHandle` before checking `DeviceIoControl` result.
- **PDH (`pdh.rs`)**: Always use `PdhAddEnglishCounterW`; check item `CStatus` is `PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA` before reading `doubleValue` from the union; treat zero valid instances from a rate counter carefully so driver resets can recover.
- **D3DKMT (`gpu_windows.rs`)**: Two-call `D3DKMTEnumAdapters2`, truncate `found` to returned `NumAdapters`, unconditionally call `D3DKMTCloseAdapter` on every opened handle. Use `saturating_add` on segment sizes.
- **IP Helper (`net.rs`)**: Access flexible array member `(*table).Table` via `std::ptr::addr_of!` (never `&(*table).Table`), and always call `FreeMibTable`.
- **Plausibility bounds**: Keep temperature readings finite and within `5.0..=125.0 °C` across sources; clamp GPU usage and summed per-process GPU share to `100.0`.

## 5. Performance Budget Reminders

Fast-tier tick runs on `spawn_blocking` every `ws_push_interval` (default 1 s, min 100 ms):
- Do not add per-process walks, `/proc` directory scans, or `Disks::refresh` to the fast tier.
- Remember Linux `PROCESS_SCAN_EVERY` (5 ticks) interacts with `refresh_cpu_usage` (every tick): changing the relative cadence changes process CPU% scaling on Linux.
- Avoid redundant allocations or clones in `Snapshot` projections — keep `HttpSystemView`, `WsSystemView`, and `NetworkView` borrowing directly from `Snapshot`.
