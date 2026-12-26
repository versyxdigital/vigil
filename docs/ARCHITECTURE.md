# Architecture

This document is the canonical map of the Vigil codebase (the `vigil` repository). It
complements the user-facing summary in [README.md](../README.md#architecture)
with the contributor-level detail an agent or new maintainer needs to make
non-trivial changes safely.

For deeper dives, see:

- [how-it-flows.md](./how-it-flows.md) — end-to-end trace from process start
  to bytes-on-the-wire.
- [runtime-semantics.md](./runtime-semantics.md) — Tokio runtime model,
  concurrency primitives, ownership patterns, shutdown propagation.
- [the-sampler.md](./the-sampler.md) — sampler internals plus per-metric
  collector behaviour.
- [the-dashboard.md](./the-dashboard.md) — the Vue dashboard in `web/`: its
  stores, transport, layouts, charts and Settings page.

## One-line description

A single-process Tokio service that ticks every `ws_push_interval` (1 s by
default), builds a `Snapshot`, appends scalar metrics to a bounded
in-memory history ring, and publishes the snapshot through a lazily
serialised per-generation JSON cache (zero JSON work while idle; shared
lock-free `Bytes` buffers once read) plus a watch channel for the native
compact window. On Windows that process normally lives in the tray and draws
its own windows; on Linux and macOS it runs headless.

## Component map

```
src/
├── main.rs              entry point: Windows mode (launcher, tray, foreground), the
│                        single-instance claim, settings, logging, the Supervisor, the
│                        private listener and the tray; waits in Supervisor::run, then
│                        shuts everything down
├── supervisor.rs        owns the sampler, the settings in use and the public listener;
│                        Start/Stop/Restart/Apply/Quit over one channel; moves the
│                        listener (apply, move_to); publishes Status; run returns an
│                        error when the server stops by itself and nothing can restart it
├── cli.rs               clap flags: --address, --port, --foreground, and hidden
│                        --post-update-wait-pid <PID> (post-update relaunch handoff)
├── updater.rs           GitHub Releases self-updater: SemVer 2.0.0 comparison, pinned
│                        HTTPS/redirect host allowlist, ETag/304 caching, streaming
│                        download + Windows PE & constant-time SHA-256 verification,
│                        install eligibility, atomic .new/.old swap with rollback,
│                        relaunch handoff and shared UpdateManager state machine
├── alerts.rs            sustained-breach alert engine (hysteresis, escalation, cooldowns,
│                        maintenance snooze/mute, wake-from-sleep grace, per-rule enable
│                        switches for all 15 rules, swap/battery/PSI/net-error/slow-probe/
│                        fast-fill-disk/probe-outage/TLS-expiry rules), bounded 100-entry
│                        in-memory incident ring (GET /events), top-3 process capture at
│                        onset, revision watch (subscribe_revision) for compact window
│                        updates, desktop sink hook and async webhook dispatcher with
│                        optional redacted Authorization header
├── config.rs            settings.json: load (first-run defaults, legacy directory migration,
│                        BOM), peek_settings (a read that never writes), validate,
│                        is_web_address, is_probe_address, parse_tcp_target,
│                        parse_expected_status, matches_expected_status,
│                        is_webhook_auth_valid, merged, atomic save; utilisation &
│                        temperature thresholds, alert settings (with AlertRules &
│                        redacted webhook_authorization), optional api_token; MIN_/MAX_PROBE_TIMEOUT;
│                        window.json (private port, Compact/HUD/Full/Settings places,
│                        theme, temp_unit, live, always-on-top pin, HUD mode, HudPrefs overlay/opacity/
│                        taskbar/segment toggles, expanded panel states, active GPU adapter
│                        index, expanded disk mountpoint keys, sparkline span & temps mode,
│                        process sort order, tray meter, show/hide & click-through hotkeys,
│                        and updater prefs)
├── desktop.rs           Windows desktop & tray helpers: global hotkey parser, HKCU Run
│                        startup registry helper, live tray tooltip formatter, 8-step
│                        quantised CPU/RAM tray meter icon & alert badge renderer
├── diagnostics.rs       privacy-safe Markdown diagnostics summary builder (used by native
│                        Settings → About → Copy Markdown and compact window diagnostics
│                        copy; redacts tokens, webhooks and authorisation headers)
├── log.rs               tracing: stdout, app.log (4 MiB cap; written only while logging
│                        is on) and the last 2000 lines in memory; level and on/off
│                        changed at run time; colour decisions
├── systemd.rs           Linux pure-stdlib systemd sd_notify(3) helper (READY=1, WATCHDOG=1,
│                        STOPPING=1 over NOTIFY_SOCKET; inert when unset or off Linux)
├── tray.rs              Windows: the launcher hand-off, the single-instance mutex, the
│                        `tray` thread (icon, opt-in 8-step meter icon, live tooltip,
│                        alert badges, mute/resume & click-through HUD toggles, NIF_INFO
│                        notifications, alert balloon click-through to compact Alerts drawer,
│                        WM_POWERBROADCAST wake guard, update menu item & balloon
│                        click-through, global show/hide & click-through hotkeys, menu,
│                        message loop) that opens and owns every window, and what each
│                        opener falls back to; retries an icon the taskbar can't take;
│                        holds a sign-out until Vigil stops
├── frame.rs             Windows: what all the windows share (no title bar, remembered
│                        place, always-on-top pin, HUD layered opacity & click-through
│                        overlay, WS_EX_TOOLWINDOW taskbar/Alt+Tab hiding, DWM visible-frame
│                        magnetic snapping & SnapAnchor docking, mode switching, track
│                        bounds, DPI changes, taskbar icons)
├── history.rs           bounded in-memory ring buffer (900 samples, columnar, including
│                        CPU/GPU temps plus internal #[serde(skip)] secondary-GPU rings)
│                        feeding GET /history and seeding compact sparklines
├── window.rs            Windows: the full dashboard's window, a WebView2 control;
│                        a quit while it is being made is no failure (not_made)
├── window_none.rs       its stand-in where it isn't built (MinGW without the feature)
├── ico.rs               picks the right-sized image out of favicon.ico for the tray
│                        icon, its menu and the windows' taskbar icons
├── native/              what Vigil's own windows are drawn with (Slint, no browser)
│   ├── mod.rs           includes what Slint makes of ui/vigil.slint; saves test previews
│   ├── surface.rs       Slint's platform and window adapter: where Slint paints, a
│   │                    block of pixels in memory
│   ├── bar.rs           which part of a window's top drags it or resizes it
│   ├── keys.rs          Windows' key presses as Slint's
│   ├── clipboard.rs     what Copy and Paste in a text field use
│   ├── snap.rs          platform-neutral magnetic monitor-edge/corner snapping geometry,
│   │                    DWM inset maths, SnapAnchor docking and HUD opacity-to-alpha helper
│   └── shell.rs         Windows: the Win32 window those pixels are shown in (painting,
│                        mouse, keyboard, hit testing, Slint's clock)
├── compact/             the Vigil window: a compact dashboard
│   ├── mod.rs           which parts build where; what the tray calls
│   ├── view.rs          words the readings, server status, alerts, multi-GPU adapters,
│   │                    expanded disk I/O, memory DIMM slots/swap, service TLS/uptime
│   │                    badges and process drill-down metadata; keeps up to 900 samples
│   │                    (15 m) for interactive 1m/5m/15m Load/Temps sparklines & hover
│   ├── spark.rs         the sparklines' monotone curves, min/max decimation, native-DPI
│   │                    composited bitmap renderer, and undecimated hover inspection
│   ├── shortcuts.rs     platform-neutral keyboard shortcut and scroll-key resolver
│   ├── host.rs          Windows: the window, fed from the sampler, server status, updates
│   │                    and alerts (Feed); title-bar Live/Pause toggle, status dot, hover
│   │                    tooltips, transient toasts, Win32 chrome & read-only process
│   │                    context menus, keyboard shortcuts/scrolling, diagnostics copy,
│   │                    Alerts drawer & quick snooze (show_alerts), multi-GPU selection,
│   │                    expanded disk persistence, sparkline span/temps controls, and
│   │                    link validation
│   └── tests.rs         draws the window into a picture on every platform
├── settings/            the Settings window
│   ├── mod.rs           which parts build where; what the tray calls
│   ├── form.rs          what each form comes to: what changed, what is wrong
│   ├── log.rs           the log folded to the width of its box
│   ├── view.rs          fills the layout in; turns its buttons into requests
│   ├── host.rs          Windows: the window; does what is asked through Panel
│   └── tests.rs         draws, presses and types on it on every platform
├── snapshot.rs          shared data model + per-endpoint projections (views)
├── sampler.rs           the tick loop and its Clock (the period on a watch channel, so
│                        set_interval retimes the running loop), refresh tiers, lock-free
│                        SamplerDemand (dormant 30-tick process throttling), SamplerState,
│                        the lazy per-generation ArcSwap JSON cache, SamplerStats
│                        (self-footprint + liveness timestamp) and the readings watch channel
├── metrics/             per-domain collectors, called from SamplerState::refresh
│   ├── mod.rs           which collectors each platform compiles; bytes_to_gib, round1,
│   │                    round2, without_marks (trademark signs out of CPU/GPU names)
│   ├── battery.rs       battery & AC power (Windows GetSystemPowerStatus, Linux sysfs,
│   │                    macOS IOKit; omitted on desktops; 15-tick slow tier)
│   ├── cgroup.rs        Linux cgroup v2 container memory-cap detector & reader (detected once;
│   │                    zero per-tick syscalls on bare metal)
│   ├── cpu.rs           model, usage, per_core, freq, physical_cores, package temp & source,
│   │                    load average (Unix)
│   ├── temp_windows.rs  Windows: the `cpu-temp` reader thread (shared memory, WMI, PDH)
│   ├── temp_parse.rs    parsers for those sources (tested on every platform)
│   ├── gpu.rs           the graphics cards: primary + full list across platforms
│   ├── gpu_windows.rs   Windows: the `gpu` reader thread (PDH counters, D3DKMT multi-GPU,
│   │                    temp & fan RPM)
│   ├── gpu_counters.rs  orders adapters and adds counters up (tested on every platform)
│   ├── gpu_linux.rs     Linux: DRM sysfs (amdgpu, Intel i915/xe idle residency, hwmon
│   │                    power/energy/fan) + DRM fdinfo per-process GPU, merged with NVML
│   ├── gpu_macos.rs     macOS: IOKit IOAccelerator (AGXAccelerator / AMD / Intel) plus
│   │                    optional dynamic libIOReport power/residency & IOHID GPU temp
│   ├── gpu_nvidia_linux.rs Linux: optional `gpu-nvml` thread via `dlopen("libnvidia-ml.so.1")`
│   │                    (power draw, temp, VRAM & per-process utilisation; respects PM)
│   ├── pdh.rs           Windows: one performance counter over all its instances
│   ├── pressure.rs      Linux Pressure Stall Information (/proc/pressure; 5-tick slow tier)
│   ├── smbios.rs        memory type, maker, configured speed (MT/s) & DIMM slot counts
│   ├── mem.rs           total/used/free/percent (cgroup v2 aware on Linux) + swap/pagefile
│   ├── disk.rs          root + all mounts (statvfs / GetDiskFreeSpaceExW)
│   │                    + cached Windows PhysicalDrives slots (60-tick) + I/O deltas
│   │                    (Linux /proc/diskstats, Windows IOCTL_DISK_PERFORMANCE, macOS
│   │                    IOKit IOBlockStorageDriver), busy saturation, avg await & queue
│   │                    + drive temperatures (hwmon / IOCTL_STORAGE_QUERY_PROPERTY, 30-tick)
│   ├── net.rs           aggregate & per-iface live rates (no loopback; Windows NDIS filters,
│   │                    discards & link speeds via GetIfTable2; Linux drops & speeds; macOS
│   │                    NET_RT_IFLIST2 64-bit link speeds & input/output queue drops)
│   ├── platform.rs      distro, kernel, uptime string, current user
│   └── process.rs       top-N by memory, by CPU and by GPU share (with instance counts);
│                        PSS-or-RSS detection
└── server/              axum HTTP + WS layer
    ├── mod.rs           routes() both listeners serve, the public (with optional auth::guard
    │                    plus unauthenticated GET /healthz) and private routers, AppState,
    │                    serve(), bind (port search), resolve_addr, browsable, probes client
    ├── auth.rs          optional public read-only auth middleware (Bearer, Basic, HttpOnly
    │                    vigil_auth cookie) backed by hot-reloadable Arc<ArcSwap<String>>;
    │                    GET /auth/status, POST /auth, DELETE /auth
    ├── control.rs       Panel (what Settings changes, test & snooze alerts, diagnostics export),
    │                    guard, and the /control API
    ├── http.rs          POST /worker, GET /system & /network (with weak ETag/304), /history,
    │                    /events, /probes, /metrics, /healthz; dashboard files (ETag/304 on
    │                    non-hashed assets); the public /control 404
    ├── metrics_export.rs lazy Prometheus 0.0.4 exposition renderer for GET /metrics
    ├── ws.rs            WebSocket upgrade, connection cap and per-client push loop
    ├── worker.rs        single-use 5-second ids for the WS handshake; generate_id
    │                    (also the control API's token)
    └── probes.rs        shared single-flight ProbeRunner (15 s TTL cache, parallel HTTP/HTTPS
                         HEAD->GET and tcp://host:port probes, hourly-cached TLS leaf DER
                         expiry inspection, 60-sample rolling uptime/latency ring, revision
                         watch channel for live HUD degraded-service notifications)

ui/                      the native windows' layouts, in Slint's language
├── vigil.slint          the one file build.rs compiles; re-exports the others
├── compact.slint        the compact window
├── settings.slint       the Settings window
├── common.slint         font imports, the Theme and Type globals, parts both use
├── icons.slint          icon outlines: Font Awesome Free, and Vigil's own graphics card
├── logo.slint           the Vigil mark
└── fonts/               the embedded TTFs, their licence (OFL.txt) and README.md

web/                     the Vue dashboard (Vite + TypeScript), embedded from web/dist and
                         served at /; its Playwright smoke test is in web/e2e; see
                         docs/the-dashboard.md
build.rs                 compiles ui/vigil.slint; runs npm ci / vite build (Node.js 20.19
                         or newer) so the binary can embed web/dist (skipped with
                         VIGIL_SKIP_WEB_BUILD); for Windows targets, gives the .exe its
                         icon and version details
Cargo.toml               dependencies per platform, the window-on-mingw feature, the
                         release profile (opt-level 3, thin LTO, strip, panic = "abort")
LICENSE                  MIT licence shipped in release archives and Debian copyright files
.cargo/config.toml       static C runtime for the Windows MSVC targets
.github/workflows/       ci.yml (dashboard + Playwright E2E, Rust fmt/clippy/test/release,
                         packaging tests, live smoke_test.py, Linux .deb & manifest checks),
                         release-pr.yml (develop -> release/next version bump PR), and
                         release.yml (multi-platform Windows/Linux/macOS release binaries,
                         .deb packages, unified SHA256SUMS.txt, Scoop/Homebrew/WinGet manifests)
.github/scripts/         bump_version.py (SemVer planner/applier), package_release.py
                         (reproducible archives, .deb builder, unified checksums, manifest
                         renderer), smoke_test.py (cross-platform release smoke test), and
                         test_package_release.py (unittest suite)
packaging/               reproducible templates for WinGet (schema 1.9.0), Scoop, Homebrew,
                         and Debian/Ubuntu .deb packages (bundling systemd/vigil.service)
systemd/                 vigil.service, a unit for running it headless on Linux
docs/                    these documents
```

How the dashboard itself is built (stores, transport, layouts, charts, its
Settings page) is in [the-dashboard.md](./the-dashboard.md). This document
covers only what the native side needs from it.

## Platform support

Linux, Windows and macOS build from the same tree. Platform-specific reads
are behind `#[cfg]` in `metrics/` and `log.rs`, each with a fallback, so a
field is present with a neutral value (`0`, `""`, `null`) where it can't be
read, except the few marked "left out" below, which are omitted from the
payload (`skip_serializing_if`):

| Metric | Linux | Windows | macOS |
|---|---|---|---|
| Disk usage | `statvfs` (psutil/df arithmetic) | `GetDiskFreeSpaceExW` | `statvfs` |
| Disk I/O, IOPS, saturation & latency | `/proc/diskstats` (bytes, IOPS, `busy_percent`, `avg_await_ms`, `queue_depth`), every `/sys/block` device but `loop*` and `ram*` (whole disks, and stacked `dm-N` / `mdN` counted again on top of them) | `IOCTL_DISK_PERFORMANCE` on cached active `\\.\PhysicalDriveN` slots (bytes, IOPS, `busy_percent`, `avg_await_ms`, `queue_depth`) | IOKit `IOBlockStorageDriver` (bytes, IOPS, `avg_await_ms`; `busy_percent` & `queue_depth` omitted) |
| Disk I/O per partition (`disks[].io`) | `/proc/diskstats`, the partition's row | `IOCTL_DISK_PERFORMANCE` on `\\.\C:` (drive letters only) | backing physical `IOBlockStorageDriver` (resolving APFS containers to their physical drive) |
| Drive temperature (`disks[].temp`) | `/sys/block/<dev>/device/hwmon` (unwrapping `dm-` slaves; 30-tick) | `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceTemperatureProperty`, admin-free on NVMe; 30-tick) | left out |
| CPU temperature & source | sysinfo components, then `/sys/class/thermal` | HWiNFO / Afterburner shared memory, LibreHardwareMonitor or OpenHardwareMonitor WMI, live ACPI thermal zone, else `0` | sysinfo components |
| GPU (`gpu`, `gpus[]`) | `/sys/class/drm` (`amdgpu`, Intel `i915`/`xe` GT idle residency, `hwmon` temp/power/energy/fan) + optional `gpu-nvml` thread via `dlopen("libnvidia-ml.so.1")` (power draw), multi-GPU | "GPU Engine" / "GPU Adapter Memory" PDH counters, `D3DKMT` for name, memory size, temperature and fan RPM, multi-GPU | IOKit `IOAccelerator` (`AGXAccelerator` on Apple Silicon, AMD/Intel on Intel Macs) + optional dynamic `libIOReport` power/residency & `IOHID` GPU die temp |
| GPU per process (`gpu`, `processes_by_gpu`) | DRM `fdinfo` (`amdgpu`/`i915`/`xe`, slow scan cadence) + NVML `nvmlDeviceGetProcessUtilization` | the same counters, by pid | left out |
| Memory hardware & container limits | SMBIOS Type 17 (root only: type, maker, speed MT/s, slots); cgroup v2 memory cap & working set when capped | SMBIOS Type 17 (`GetSystemFirmwareTable`: type, maker, speed MT/s, slots) | `""` / left out |
| Swap / pagefile (`mem.swap_*`) | `sys.total_swap()` / `used_swap()` | `sys.total_swap()` / `used_swap()` | `sys.total_swap()` / `used_swap()` |
| Service integration | `systemd` `sd_notify(3)` (`READY=1`, `WATCHDOG=1`, `STOPPING=1`) when `NOTIFY_SOCKET` is set | system tray, native Slint windows, WebView2 window, wake-from-sleep guard (`WM_POWERBROADCAST`) | headless (`launchd`) |
| Pressure Stall (`pressure`) | `/proc/pressure/{cpu,memory,io}` (5-tick) | left out | left out |
| Battery / AC power (`battery`) | `/sys/class/power_supply` (15-tick; left out on desktops) | `GetSystemPowerStatus` (15-tick; left out on desktops) | IOKit `IOPSCopyPowerSourcesInfo` (15-tick; left out on desktops) |
| Load average | `getloadavg(3)` | `null` | `getloadavg(3)` |
| Process memory | PSS when readable, else RSS | working set (`"rss"`) | RSS |
| Network throughput | every interface but loopback (per-adapter rates kept for all) | sysinfo's adapters (connected, with a hardware address), NDIS filter interfaces hidden | every interface but loopback |
| `/network` interfaces | all, loopback included | the same as throughput | all, loopback included |
| Net drop counters & link speed | `/proc/net/dev` & `/sys/class/net/*/speed` (5-tick) | `GetIfTable2` (`InDiscards`/`OutDiscards`, active link speed) | `sysctl` `NET_RT_IFLIST2` (`if_msghdr2` / `if_data64`: `ifi_iqdrops`, `ifm_snd_drops`, 64-bit active `ifi_baudrate`) |
| Tray and own windows | none (headless) | tray icon, compact window, Settings, full dashboard's window | none (headless) |
| Shutdown | Ctrl-C, SIGTERM | Tray copy: Quit (tray menu or Settings), sign-out or shutdown (`WM_ENDSESSION`). `--foreground`: Ctrl-C, Ctrl-Break, console close (sign-out and shutdown end it without a clean stop) | Ctrl-C, SIGTERM |

Wherever a private listener runs, `POST /control/quit` also stops Vigil.
With no tray and no private listener, a public server that stops by itself
also ends the process, with exit status 1 (see [Shutdown](#shutdown)).
Restart is not a shutdown: it runs in the same process.

Modules are gated in `main.rs`: `compact`, `desktop`, `native`, `settings` and `ico`
compile on Windows and, on every platform, into test builds; `frame` and
`tray` are Windows-only; `window` is `window.rs` on MSVC (or MinGW with the
`window-on-mingw` feature) and `window_none.rs` in other Windows builds. Inside those,
`compact/host.rs`, `settings/host.rs` and `native/shell.rs` are
Windows-only. In `metrics/`, `temp_parse` and `gpu_counters` build on
Windows and in tests everywhere, `gpu_linux` and `gpu_nvidia_linux`
on Linux and in tests everywhere, `gpu_macos` on macOS and in tests
everywhere, and `temp_windows`, `gpu_windows` and `pdh`
on Windows only.

## Data flow

The producer/consumer split is the single most important shape of this
service. **One producer, many consumers, zero per-request work.**

```
     sysinfo, /proc, /sys, IOKit, Win32 (disk IOCTLs,    Own reader threads (1 s polls):
     GetDiskFreeSpaceExW, GetIfTable2, SMBIOS, power)    Windows `cpu-temp`/`gpu`, Linux `gpu-nvml`
                    |                                              |
                    v   spawn_blocking                             | newest reading,
                +---+------------------+                           | read each tick
  tick every -->|     SamplerState     |<--------------------------+
  ws_push_      | (System, Disks, ...) |
  interval      +----------+-----------+
                           | build
                           v
                +----------+-----------+
                |     Arc<Snapshot>    |
                +----------+-----------+
                           | store generation + ring append (no eager serde_json)
          +-----------------+-----------------+-------------------+-------------------+------------------+
          v                 v                 v                   v                   v                  v
     http_system        ws_system          network          HistoryStore         AlertEngine    watch<Arc<Snapshot>>
    lazy ArcSwap       lazy ArcSwap       lazy ArcSwap      900-pt ring        100-item ring             |
          |                 |                 |                   |                   |                  v
     GET /system       WS /connect       GET /network       GET /history        GET /events       compact window
          v                 v                 v                   v                   v           (Windows; seeds
      hit -> clone      hit -> clone      hit -> clone       slice tail         newest first      sparklines, reads
     send bytes        send frame        send bytes          send JSON         + tray/webhooks    Snapshot itself)
```

Each sampler tick stores one `Arc<Snapshot>` and bumps a generation counter
without running `serde_json`. On a cache hit (the same generation), every
HTTP or WebSocket read is two atomic pointer loads and a `Bytes` refcount
bump — no serialisation, no copies, no metric reads, no locks. Only the
first reader of a given view in a new generation serialises that projection,
so when Vigil sits idle in the tray or drives only its native compact
window, zero JSON serialisation occurs per tick. The WebSocket path also
checks the bytes are UTF-8 as it wraps them in a text frame, a scan without
a copy. The public listener and the window's private one share the same
`Arc<CachedJson>`, `Arc<HistoryStore>` and `Arc<AlertEngine>`.

The three cached JSON slots exist because the wire formats differ:

- `http_system` — full payload for `GET /system` ([HttpSystemView](../src/snapshot.rs)).
- `ws_system` — slimmer WebSocket frame; `uptime` is top-level, no
  `user` / `platform` ([WsSystemView](../src/snapshot.rs)).
- `network` — interface list + per-iface stats for `GET /network`
  ([NetworkView](../src/snapshot.rs)).

The history ring (`HistoryStore`) records scalar telemetry on each post-seed
tick, and the watch channel keeps the newest `Arc<Snapshot>` on every
platform, though only the compact window on Windows subscribes to it.

WebSocket frames are not tied to sampler ticks: each session runs its own
timer and re-reads `AppState::push_interval_ms` before every frame, so a
frame carries whatever buffer is newest when it goes out.

On the public API (guarded by `auth::guard` whenever `api_token` is non-empty,
with `GET /healthz` intentionally mounted outside the guard for unauthenticated
liveness probes), `/system` and `/network` emit weak generation `ETag`s
(`W/"<gen>"`) and return `304 Not Modified` on matching `If-None-Match`,
`/probes` deduplicates live HTTP/HTTPS (`HEAD` → `GET` on 405, plus hourly TLS
leaf expiry) and `tcp://host:port` checks through a shared single-flight
`ProbeRunner` (15 s TTL cache, 60-sample rolling history) and feeds results
into `AlertEngine`, `/metrics` renders Prometheus 0.0.4 text exposition lazily
from the cached snapshot, footprint, cached probes and active alert state,
`/history` slices the in-memory ring buffer and serialises the requested tail,
`/events` returns the newest sustained-breach, probe-outage and TLS-expiry
incidents from `AlertEngine`, and `POST /worker` makes a random id, stores it
and starts a 5-second expiry task. On the private listener, the `/control`
handlers read and write the settings file, test alert delivery, wait on the
supervisor and start programs.

## Process model

```
            Tokio current-thread runtime (the main thread)
            |
            +-- main task ------------ Supervisor::run: one select! over the
            |                          command channel, the public server's
            |                          task and wait_for_signal(); commands
            |                          are handled one at a time. Returns on
            |                          a signal or Quit, or with an error
            |                          when the server stops by itself and
            |                          nothing can start it again; then main
            |                          shuts down
            |
            +-- sampler task --------- a tick every ws_push_interval; each
            |                          tick spawn_blocking(refresh). Owned by
            |                          the Supervisor's Sampler, which retimes
            |                          it in place when the interval changes;
            |                          ends when the Sampler stops or is
            |                          dropped
            |
            +-- public server task --- server::serve, one per run of the
            |       |                  listener: ended and started again by
            |       |                  the Supervisor; absent while stopped
            |       +-- connection tasks -- one per TCP connection (axum)
            |       +-- WS session tasks -- one per client: push loop
            |       +-- worker expiry ----- one per POST /worker, sleeps 5 s
            |
            +-- private server task -- the window's own listener (see below),
            |                          with the same kinds of task under it;
            |                          lives for the whole run
            |
            +-- status, alert & ------ Windows tray only: forwards Status URLs,
            |   telemetry forwarders   AlertEngine summaries, and throttled (<= 0.5 Hz)
            |                          CPU/RAM/GPU metrics to tray tooltip & meter icon
            +-- probe monitor -------- 30 s fallback task checking configured
            |                          probes when alerts are on and no viewer
            |                          has polled /probes recently
            +-- systemd watchdog ----- Linux only, spawned only when NOTIFY_SOCKET
            |                          and WATCHDOG_USEC are set; pings WATCHDOG=1
            |                          at half the watchdog period while healthy
            +-- startup update check - one-shot task 5 s after launch (when
            |                          enabled); queries GitHub Releases with
            |                          ETag and notifies the Windows tray on hit
            +-- webhook tasks -------- bounded (max 8) on-demand async POSTs
            |                          spawned when alerts fire or recover
            |
            +-- tray-thread work ----- spawned from the tray thread through
                                       compact::Feed's runtime Handle: the
                                       readings forwarder (WM_READINGS),
                                       service checks, and Settings'
                                       Panel::change / Panel::server calls
```

The OS threads:

| Thread | Where | Does |
|---|---|---|
| main | every platform | runs the runtime and every task above |
| blocking pool | every platform | each tick's `SamplerState::refresh` (and a new `SamplerState` after a failed tick); name lookups of the listen address (`resolve_addr`) and, through reqwest, of the service checks' hosts; the look-only reads of `settings.json` (`config::peek_settings_off_thread`). Tokio makes these threads as they are needed |
| `tray` | Windows tray copy | the hidden tray window, the icon and menu, the compact window, Settings and the full dashboard's window, and the Win32 message loop they all share |
| `cpu-temp` | Windows | the CPU temperature (shared memory, WMI, thermal zones) |
| `gpu` | Windows | all GPU readings and each process's GPU share |
| `gpu-nvml` | Linux (with NVIDIA display PCI hardware) | NVIDIA GPU readings via `dlopen("libnvidia-ml.so.1")`, deferring initialisation while all cards are runtime-suspended |

`cpu-temp`, `gpu` (Windows) and `gpu-nvml` (Linux) are owned by `SamplerState`,
so every process that samples on those platforms has them, tray or `--foreground`
alike. Each polls, publishes its newest reading for the tick to pick up (an
`AtomicU64`, a `Mutex<Latest>`, or a `Mutex<NvmlLatest>`), and sleeps 1 s,
whatever `ws_push_interval` is. Each holds only a `Weak` and returns at the
top of its next loop once the state has been dropped, so a new `SamplerState`
(at start, or after a failed tick) brings new threads and the old ones end
after their current poll.

Single runtime thread for everything async. Each tick's refresh goes to the
blocking pool so the runtime thread stays free; see invariant 2 for what
still runs on it.

### Windows: the launcher and the tray copy

On Windows, `tray::mode` decides what the process that was started is.
`VIGIL_TRAY_CHILD=1` makes it the tray copy. `--foreground`, session 0 (a
`SYSTEM` task) or a stdout that isn't a console makes it run in its console,
as on other platforms. Anything else makes it a launcher, which never starts
the runtime's work:

- It counts as double-clicked when the console has only this process in it
  (`GetConsoleProcessList`), and then hides that console.
- It probes the named mutex `Global\VigilCollector` without claiming it. If
  it is taken and the launcher was double-clicked, it posts to the running
  copy's hidden window (class `VigilCollectorTray`) to open the compact
  window, and exits 0. Otherwise it prints `Vigil is already running at
  <url>. …`, with the URL read from that window's title (`Vigil <url>`), and
  exits 1 (with a message box when double-clicked). When the running copy
  has no tray window (a `--foreground` copy or a `SYSTEM` task), or its
  server is stopped, the message is `Vigil is already running on this
  computer.` instead.
- It starts the same program with the same arguments, `VIGIL_TRAY_CHILD=1`,
  stdin set to null and `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, so the copy
  has no console and Ctrl-C in the terminal can't reach it. It adds
  `VIGIL_FORCE_COLOR=1` when its own console shows colour, and
  `VIGIL_FIND_FREE_PORT=1` when double-clicked. stdout and stderr are piped.
- It relays the copy's stdout line by line until the line
  `vigil:listening`, which the copy prints once the public
  listener is up (and so after the tray has started), then exits 0. If
  stdout closes first, the copy has stopped during startup: the launcher
  prints the copy's stderr (read to the end on a thread of its own) and
  exits 1, and when double-clicked it also shows the relayed lines (colour
  codes removed) and stderr in a message box.

Every Windows copy except the launcher claims `Global\VigilCollector` before
reading settings or opening the log, so only one runs per computer and a
second can't clear the running copy's log.

With `VIGIL_FIND_FREE_PORT=1` and no `--port`, `server::bind` moves past a
taken or reserved port (`AddrInUse`, or `PermissionDenied`, which is how
Windows reports the ports Hyper-V and WSL reserve), trying up to
`PORT_SEARCH` = 100 ports. The Supervisor keeps searching on every Start and
Restart until a port is chosen in Settings. The search never rewrites the
settings file's port: `Status.port`, which Settings' port field shows, stays
the configured one, while the tooltip and Settings' listen line
(`Status.listen`) show the one in use. A move made by `Apply` never searches
(`Supervisor::move_to` binds with the search off). In a copy that has moved
on (configured 4500, listening on 4501), a change that names `port_number`
is listened on as asked and ends the search, even when the server doesn't
move: 4501 keeps the server running where it is, and 4500 moves it back,
opening 4500 before closing 4501 (if 4500 is still taken the change is
refused with 409 and nothing changes, the search included). The Settings
forms send `port_number` only when it differs from `Status.port`, so only
the API can ask for 4500 there. A change of address alone moves the server
to the new address on the port in use, and the search goes on. `main` binds
before starting the tray so the tooltip, the menu's address, Open in browser
and the hidden window's title show the port actually used; later changes
reach the tray through the status forwarder.

The tray copy runs the model above plus the `tray` thread. `Tray::start`
spawns it and waits until its hidden window is made. If the thread or that
window can't be made, `main` returns the error ("couldn't start the tray's
thread: …", "couldn't create the tray window: …" or "the tray thread
stopped during startup"). This copy has no console, so without that window
nothing could show it, quit it or tell it Windows is signing out; it exits
1 before its ready line, and the launcher reports why. The thread sets
per-monitor-v2 DPI awareness (so the icon and menu are drawn at the
display's real size) and single-threaded COM (WebView2 and `ShellExecuteW`
need it), creates a hidden top-level window, adds the icon and runs the
message loop. The window is top-level rather than message-only because
only top-level windows get `WM_ENDSESSION` (see [Shutdown](#shutdown))
and the `TaskbarCreated` broadcast (which adds the icon when Explorer
starts or restarts); `ChangeWindowMessageFilterEx` lets `TaskbarCreated`
and `WM_OPEN_DASHBOARD` through even when Vigil runs as administrator (while
leaving `WM_COMMAND` filtered). Each window it opens is a
thread-local of that thread.

An icon the taskbar can't take (Explorer not started yet, or too busy to
answer, typically just after signing in) is not an error. The tray logs
"The taskbar couldn't take the tray icon yet, so trying again until it
can" and tries again every 5 s (`ICON_RETRY_MS`) and on each
`TaskbarCreated`; whichever retry gets it in logs "The tray icon is in the
notification area now". The same happens when Explorer restarts and the
first add fails.

Menu choices reach the supervisor as `supervisor::Command`s over one
unbounded channel, the same one `Panel` (Settings and the control API) sends
on. The menu's connection count is the public server's `active_ws` counter,
which `main` creates and shares with both. The hidden window also takes `WM_COMMAND` with a menu id in the low word of
`wParam`, which `tray.rs` offers to scripts: 1 Restart, 2 Quit, 5 Open Vigil,
7 Open in browser, 8 Settings, 9 Stop or Start serving, 10 Full dashboard,
11 Update, 12 Mute alerts (30 min), 13 Mute alerts (2 hours), 14 Resume alerts,
and 15 Toggle click-through HUD. It also handles `WM_POWERBROADCAST`
(`PBT_APMRESUMESUSPEND` / `PBT_APMRESUMEAUTOMATIC`) to trigger the 15-second
wake-from-sleep alert grace window.

What each opener shows, and what it falls back to (each fallback is logged
as a warning once per run):

| Asked for by | Opens | If that can't be opened |
|---|---|---|
| Open Vigil, a double-click on the icon, a second copy | the compact window | the full dashboard |
| Full dashboard (menu, the compact window's expand button) | the WebView2 window | the browser; nothing while the server is stopped |
| Settings (menu, the gears) | the Settings window | `settings.json` in its usual program |

The compact window and Settings both need `compact::Feed` (the readings,
history, alert engine, shared `Arc<ProbeRunner>`, and a runtime `Handle`).
Building `Feed` cannot fail; `main` shares the supervisor's `ProbeRunner`
directly with both windows and the listeners.

Restart does not start a new process: the supervisor stops the listener,
re-reads the settings file and binds again.

### Shutdown

`Supervisor::run` returns on Quit or a signal, or with an error when the
public server stops by itself and nothing can start it again (below).
Then `main`, in this order:

1. drops the command receiver, so a `Panel` request still queued or sent
   from then on (a Settings window job, `PUT /control/settings`,
   `POST /control/server/…`) fails at once with "Vigil is shutting down."
   (409 from the API);
2. in the tray copy, posts `WM_CLOSE` to the tray's hidden window
   (`Tray::close`) without waiting for it: the icon goes, the message loop
   ends, and the tray thread closes Settings, the compact window and the
   full dashboard's window (each saving its place);
3. stops the public server and the sampler (`Supervisor::shutdown`: open
   WebSockets get Close 1001, `serve` waits up to 2 s for them, and the
   whole stop is cut off after 5 s);
4. tells the private listener to stop, and aborts it after 3 s;
5. drops the `Tray`, which lets a sign-out the tray thread is holding go
   on, and joins that thread.

`main` then returns `run`'s result. The mutex is released when the process
exits.

**When the server stops by itself.** A run that stays up
(`Supervisor::stay_up`: the tray copy, or any run with a private listener,
since the tray menu or Settings can start the server again) logs the
error, shows it in `Status.error` and keeps running. Any other run (Linux,
macOS or Windows `--foreground`, with no private listener) gets the error
back from `run` and exits with status 1, stderr showing `Error:` and then
`the server stopped by itself`, the server's own error or
`the server task failed: …`, so systemd's `Restart=on-failure` or launchd's
`KeepAlive` can start it again.

**Sign-out or shutdown.** The tray thread handles `WM_ENDSESSION` (with
`wParam` TRUE) in `session_ending`: it logs "Windows is signing out or
shutting down", closes Settings, the compact window and the full
dashboard's window (saving their places), removes the icon and sends Quit.
It doesn't answer until `main` reaches step 5, waiting `END_SESSION_WAIT`
(4.5 s) at most; if that runs out it logs "Windows is going on before Vigil
has finished stopping" and lets the session end. From then on (`ending` in
the tray's `State`) the window procedure lets go of whatever arrives behind
it (a click or menu choice on the icon, a second copy asking for the
window, the icon's retry timer, `TaskbarCreated`), so nothing reopens and
the icon stays away. Nothing `main` does meanwhile waits on the tray
thread; it only posts to it. The three windows' `close` functions do
nothing the second time, so closing them again on the way out is harmless.

## Critical invariants

These are the load-bearing properties of the system. Breaking any of them is
a regression even if tests still pass.

1. **The sampler must never die.** Loss of the tick task means stale buffers
   forever and no log signal. `refresh` itself can't fail. A tick that
   panics (debug and test builds; release builds abort on panic) drops the
   state, and the next tick builds a new one inside its `spawn_blocking`;
   if that fails it logs "sampler state rebuild failed: …" and the tick
   after tries again ([sampler.rs](../src/sampler.rs)). A new interval
   doesn't restart the loop: `Sampler::set_interval` can't fail, and only
   retimes it. The loop ends only when the `Sampler` is stopped or dropped.

2. **Read paths never call sysinfo.** HTTP/WS handlers only `load` from
   `ArcSwap`; every metric is read by the sampler. If you find yourself
   adding a metric read in a handler, stop and add it to the sampler
   instead. Each tick's refresh runs in `spawn_blocking`, and so does a new
   `SamplerState` after a failed tick; only `Sampler::start`, once at
   start-up, builds the state and takes the seed refresh synchronously on
   the runtime thread. A source that is slow or can hang gets a thread of
   its own, as the Windows GPU and CPU-temperature readers have. Other
   waits stay off the runtime thread too: `/probes`, the compact window's
   checks and `GET /control/settings` read `settings.json` on the blocking
   pool, and `resolve_addr` looks host names up there. A Restart
   (`read_settings`) and `Panel::change` (`read_settings`, then
   `save_settings`) read and write the settings file on the runtime
   thread itself.

3. **Per-tick allocation is bounded.** Each tick builds one `Snapshot`
   (cloning the cached process lists into it), publishes it by generation into
   `CachedJson` (whose three JSON buffers serialise lazily on first read per
   generation) and sends one `Arc<Snapshot>` on the watch channel, regardless
   of client count. Old buffers free as readers drop their `Bytes` clones.
   Steady-state heap does not scale with concurrent clients.

4. **CLI flags override the settings file until the user chooses
   otherwise.** `address` and `port` come from CLI if provided, else from
   `~/.vigil/settings.json`, and a Restart keeps them. Saving
   an address or port in Settings is the one thing that drops
   the matching flag for the rest of the run
   ([Supervisor::apply](../src/supervisor.rs)); a save the running server
   can't take leaves the flags as they were. The probe list and timeout
   are read again, without writing the file, on every `/probes` request
   and every compact-window check, so operators can edit them without a
   restart ([probes.rs](../src/server/probes.rs)).

5. **The control API is never on the public listener.** `/control` is
   mounted only by `server::private_router`; `server::router` answers 404
   for `/control` and `/control/{*rest}` explicitly, so a later fallback
   change can't expose it (`/control/` with a trailing slash falls through
   to the dashboard page, which exposes nothing). The private listener binds
   `127.0.0.1` only, and `control::guard` checks every request to it, the
   dashboard's files included: first the `Host` header (`127.0.0.1:P`,
   `localhost:P` or `[::1]:P`), then the token (an `Authorization: Bearer`
   header or the session cookie; `/control/session` checks it itself), and,
   for a request that changes something and carries only the cookie, that
   any `Origin` is one of those same addresses
   ([control.rs](../src/server/control.rs)).

6. **A change that can't be applied changes nothing.** Moving the
   listener opens the new port before closing the old one (or goes back
   to the old address when only the address changed), and the settings
   file is written only after the running server has taken the change. A
   move that fails also leaves the `--address`/`--port` overrides and the
   free-port search as they were. A change that comes to the socket
   already in use (`localhost` for `127.0.0.1`, or the port a search
   found) is saved without restarting the server. The exceptions: while
   the server is stopped, only the address is checked, so a taken port is
   saved and shows up at the next Start; and when only the address changes
   and neither it nor the old one can be bound again, the server is left
   stopped with the reason in `Status.error` (nothing is saved).

7. **Vigil's own windows live on the tray thread.** Slint's platform,
   timers and animation state are per thread: `surface::open` installs the
   platform once per thread and picks up the window adapter Slint has
   made. So the compact window and Settings must be made and used on the
   tray thread (each test draws on its own thread), and they share one
   Slint clock. The full dashboard's window lives there too, because
   WebView2 needs that thread's message loop and COM.

## The window and the control API

This is about the window for the full dashboard, which is a web page in
a WebView2 control, and the private listener it loads from. (The window the
tray icon opens and Settings are different ones; see
[The compact window](#the-compact-window) and
[The Settings window](#the-settings-window).) The page knows it is in this
window because the window gives it `window.ipc`. Whether it has Settings at
all it learns by asking for `/control/status`, which only a private listener
answers: the window's own, or one started with `VIGIL_CONTROL_PORT` and
`VIGIL_CONTROL_TOKEN`. In the window the gear asks the collector for the
Settings window (`settings` over `window.ipc`). Anywhere else a private
listener answers, the gear is a link to the dashboard's own Settings page
(`/settings`, lazily loaded), which is how that page is worked on (see the
README's Development section). The page's side of all this is in
[the-dashboard.md](./the-dashboard.md).

```
 tray thread (Win32)                           tokio runtime
 ┌──────────────────────────────┐              ┌──────────────────────────────────┐
 │ icon + menu ─────────────────┼── Command ──▶│ Supervisor                       │
 │ Settings window ─▶ Panel ────┼── Command ──▶│   owns the sampler and the       │
 │                              │              │   public listener (address:port) │
 │ tooltip, menu ◀──────────────┼── Status ────┤   publishes Status (watch)       │
 │                              │              │                                  │
 │ full dashboard (WebView2)    │              │ private listener 127.0.0.1:P     │
 │   └ loads 127.0.0.1:P ───────┼── HTTP ─────▶│   dashboard + API + /control     │
 │                              │              │   /control ─▶ Panel ─▶ Command   │
 └──────────────────────────────┘              └──────────────────────────────────┘
```

- **Supervisor** ([supervisor.rs](../src/supervisor.rs)). One owner for
  the sampler, the settings in use and the public listener. `Start`,
  `Stop`, `Restart`, `Apply` and `Quit` arrive on one channel from the
  tray menu and from `Panel` (the Settings window directly, the web
  Settings page through the control API), so there is no second path that
  could disagree about whether the server is up. Only `Panel::change` sends
  `Apply`. `Restart` and `Apply` go through `Supervisor::adopt`, which takes on
  what applies without moving the listener: the connection cap and push
  interval are atomics that `ws.rs` reads per connection and per frame, the
  tick rate goes to `Sampler::set_interval`, which retimes the running
  loop, and the log level and switch go through `log::apply`
  (`tracing_subscriber::reload`, and the file's on/off).
- **Private listener** ([server::private_router](../src/server/mod.rs),
  opened by `private_listener` in [main.rs](../src/main.rs)). It exists in
  two cases. The tray copy opens it in a build with the full dashboard's
  window (`HAS_WINDOW`: MSVC, or MinGW with `window-on-mingw`): on the port
  remembered in `window.json` if that is still free, else on one the OS
  picks, which is then remembered. And on any platform, in any mode, when
  `VIGIL_CONTROL_PORT` (a valid port) and `VIGIL_CONTROL_TOKEN` (not empty)
  are both set, it uses that port and token instead, even in the tray copy;
  if that port can't be bound there is no private listener at all. It binds
  `127.0.0.1` only. It serves the same routes as the public one plus
  `/control`, with no CORS layer, all behind `control::guard`. It has its own
  connection counter and a fixed cap of 8 (`WINDOW_MAX_WS`: one for the
  window, the rest for reloads that overlap), independent of
  `max_ws_connections`, so the window can't be locked out by the public
  limit and isn't counted in it. It shares the sampler's buffers and
  `push_interval_ms` with the public listener. It keeps running while the
  public server is stopped, which is what lets "Stop" mean "stop serving
  others" rather than "stop monitoring". Keeping the same port keeps what
  the page stores in the WebView2 profile, which is kept per origin (its
  live/static choice, say); the theme and display temperature unit don't
  depend on it, as `start_in_prefs` sets both each time the window opens. If the listener
  can't be opened, the full dashboard opens in the browser.
- **Session.** The window is navigated to
  `/control/session?token=...`, which sets the cookie
  `vigil_session=<token>; Path=/; HttpOnly; SameSite=Strict` (a session
  cookie: no expiry) and answers 303 to `/` (or to `/settings`
  with `next=settings`), so the token isn't left in the address or the
  page's scripts. A wrong token gets 401. The token is 32 bytes from the
  OS's random source, base64url-encoded (`worker::generate_id`), made once
  per run, unless `VIGIL_CONTROL_TOKEN` gives one. It is compared in
  constant time. Tools can send `Authorization: Bearer` instead.
- **Window** ([window.rs](../src/window.rs)). A plain Win32 window
  (class `VigilWindow`, title "Vigil") on the tray thread hosting a `wry`
  WebView2 control, created when opened and destroyed when closed, so an
  unopened window costs nothing (the control's browser processes exist only
  while it is open). It opens at 1180×760 (pixels at 100% scaling) and can't
  be made smaller than 360×300; after that it opens where `window.json`'s
  `full` says, maximised again if it was. Before WebView2 paints,
  `WM_ERASEBKGND` fills the window with the saved theme's canvas colour
  (`#101014` in dark mode or `#f2f2f4` in light mode), matching the control's
  own background colour so light mode opens without a black flash. The profile lives in
  `%LOCALAPPDATA%\Vigil\WebView2`, because WebView2's default, beside the
  program, can't be written under Program Files. Devtools are on only in
  debug builds. It has no title bar: `WM_NCCALCSIZE` gives that strip to the
  page, and `SiteNavbar.vue` draws the buttons and reports presses with
  `window.ipc.postMessage` (the words are in the table below). The side and
  bottom resize borders, the shadow and snapping stay Windows' own. The
  listener's own pages and any address that isn't http(s) stay in the
  window; other http(s) links go to the default browser, and new-window
  requests are always refused (http(s) ones open in the browser). While the
  control is being made (which runs the message loop), a second open, a
  close and the page's title-bar requests are ignored. If WebView2 isn't
  installed the tray falls back to the browser. If Vigil is told to quit
  while the control is being made, wry's wait for WebView2 (webview2-com's
  own message loop) keeps the `WM_QUIT` and gives up with `TaskCanceled`;
  `not_made` posts the quit again for the tray's loop and opens nothing in
  the browser. Either way the half-made window and its icons are
  destroyed. `window::close` can be called again, and from a message that
  arrives while the window's own code holds its state (a `WM_ENDSESSION`
  during `evaluate_script`, say), when it leaves the window open for the
  next call. While the window is minimised the control is hidden
  (`show_page`), because WebView2 doesn't otherwise tell the page it can't
  be seen and the charts would go on drawing.
- **The page's layouts.** The window opens with room for the full
  dashboard. Narrower than 900 CSS pixels (`FULL_FROM_PX` in
  [useCompactLayout.ts](../web/src/composables/useCompactLayout.ts); more
  window pixels on a scaled display), the page in this window shows its
  compact layout instead; a browser always gets the full one. That layout
  is the one the native compact window (below) was copied from. A monitor
  shouldn't be the busiest thing it monitors, and a page that redraws on
  every display frame is: it measured about one whole core. So everything
  that moves on the page's charts draws on one shared frame clock, which
  stops while the page is hidden; how, and the rules for a new chart, are in
  [the-dashboard.md](./the-dashboard.md).

What the page and the window say to each other:

| Page → window (`window.ipc.postMessage`) | The window |
|---|---|
| `drag`, `resize:top`, `resize:top-left`, `resize:top-right` | lets go of the mouse (`ReleaseCapture`) and posts itself the `WM_NCLBUTTONDOWN` a real title bar or top border would (`HTCAPTION`, `HTTOP`, `HTTOPLEFT`, `HTTOPRIGHT`), so moving, snapping and resizing are Windows' own |
| `minimize`, `maximize`, `close` | `ShowWindow` (`maximize` restores a maximised window), or posts `WM_CLOSE` |
| `state` | answers with `vigil:window` |
| `settings` | opens the Settings window (`tray::open_settings`) |
| `updates` | opens the Settings window straight to the About / Updates panel (`tray::open_updates`) |
| `theme:dark`, `theme:light`, `theme:auto` | `compact::theme_changed`: the compact window and Settings follow, `window.json` keeps the mode, and `theme:auto` reconciles WebView2 with Windows' authoritative `AppsUseLightTheme` |
| `temp-unit:c`, `temp-unit:f` | `compact::temp_unit_changed`: Compact, Settings, and the tray hover tooltip follow, and `window.json` keeps `temp_unit` |

| Window → page | When |
|---|---|
| `window.ipc` exists | always: it is how the page knows it is framed |
| an initialisation script, `start_in_prefs` | before the page's scripts, the first load of each window (sessionStorage `vigil:themed` and `vigil:temp-unit-seeded`): writes the native windows' saved theme into localStorage `theme` as `{theme, active}` and display temperature unit into localStorage `tempUnit` as `{unit}` |
| `vigil:window` event, `{ maximized }` | on `state`, and on every `WM_SIZE` that is maximised or restored |
| `vigil:theme` event, `{ mode, active }` | when the theme mode changes in Compact or Settings, or when Windows broadcasts a live `WM_SETTINGCHANGE` (`ImmersiveColorSet`) theme flip while in `Auto` mode; the page applies it without posting back |
| `vigil:temp-unit` event, `'c'` \| `'f'` | when the display temperature unit changes in Compact or Settings; the page applies it without posting back |

`start_in_prefs` writes the `theme` and `tempUnit` stores' saved entries
directly, so it depends on those stores' ids being `theme` and `tempUnit`,
on both being persisted to localStorage under their ids as JSON, and on
their fields being `{theme, active}` and `{unit}` respectively. The Rust
test checks only the script's text; renaming either store or changing its
persist options breaks the window's starting preferences without a failing
test.

| Route | Does |
|---|---|
| `GET /control/session?token=&next=` | Starts the window's session (303 + cookie; 401 for a wrong token) |
| `GET /control/status` | `version`; the supervisor's `Status` (`serving`, `listen`, `url`, `address`, `port`, `address_from_cli`, `port_from_cli`, `error`); the public server's `connections {active, max}`; `uptime_secs`; `paths {settings, log}`; `log_level_locked`; `footprint {last_tick_ms, avg_tick_ms, rss_mib, cpu_percent}`; optional `alerts_snoozed_until_ms` |
| `GET /control/settings` | The settings file, read on the blocking pool with `config::peek_settings`, which never writes it: the defaults if it is missing, can't be read or doesn't parse |
| `PUT /control/settings` | A JSON object of the keys to change, laid over the file (not the settings in use): validated, applied to the running server, then saved. 200 `{settings, status}` |
| `POST /control/server/{start,stop,restart}` | Same as the tray menu; 200 with the status body |
| `GET /control/logs?after=N` | `{lines: [{seq, text}], newest}`: lines numbered above `N` from the in-memory buffer (the last 2000) |
| `POST /control/open/{logs,settings,browser}` | Opens the log folder, the settings file, or the public dashboard in the default browser (with `explorer.exe`, `open` or `xdg-open`); 204 |
| `POST /control/alerts/test` | Sends a synthetic test alert through the Windows tray and/or configured webhook (optional JSON overrides for unsaved form fields); 200 `{message}`, 400 invalid/no channels, 502 upstream webhook failure |
| `POST /control/alerts/snooze` | Mutes alert notifications for `{ "minutes": 1..=1440 }` (`0` clears the mute immediately); 200 `{ snoozed_until_ms }`, 400 out of range |
| `GET /control/update` | Current `UpdateSnapshot` (phase, current/latest version, release info, progress, staged binary metadata, install eligibility, preferences, error) |
| `POST /control/update/check` | Triggers a manual GitHub Releases check (deduplicated if already busy); 200 `UpdateSnapshot` |
| `POST /control/update/download` | Starts streaming and verifying `SHA256SUMS.txt` and `vigil.exe` in the background; 200 `UpdateSnapshot`, 409 if no update is available |
| `POST /control/update/cancel` | Aborts an active download and cleans up its `.part` file; 200 `UpdateSnapshot` |
| `POST /control/update/install` | Re-verifies the staged executable, performs an atomic `.new`/`.old` swap with rollback on error, relaunches with `--post-update-wait-pid`, and sends `Command::Quit`; 200 `UpdateSnapshot`, 409 if not ready or ineligible |
| `PUT /control/update/prefs` | Updates `check_on_launch` and/or `skip_version` (JSON `null` clears) and persists them to `window.json`; 200 `UpdateSnapshot` |
| `POST /control/update/open-folder` | Opens the staged update folder in the OS file manager (for read-only directories or Cargo checkouts); 204, 409 if nothing is staged |
| `POST /control/quit` | 202, then Vigil stops |

Errors are `{"error": "..."}`, a sentence fit to show:

- 400 — not valid: an unknown key, a wrong type, or a value `validate` refuses.
- 401 — no token, or a wrong one ("This page belongs to Vigil's full
  dashboard window…"), or a wrong token at `/control/session` ("That link
  has expired.").
- 403 — a `Host` that isn't this listener, or a change from another site's page.
- 404 — no such server action or open target.
- 409 — couldn't be applied (for example a port in use, or "Vigil is
  shutting down." once `Supervisor::run` has returned), or `open/browser`
  while the server is stopped.
- 500 — applied but not saved, or the system couldn't open the path.
- 502 — upstream webhook delivery failed during `POST /control/alerts/test`.

axum's own rejections are plain text, not JSON: a body that isn't
`application/json` gets 415, malformed JSON or a bad query (`token`
missing, `after` not a number) gets 400, and a wrong method gets 405.

For development, `VIGIL_CONTROL_PORT` and `VIGIL_CONTROL_TOKEN` start the
private listener on any platform (see the README's Development section).

## The compact window

The window the tray icon opens ([src/compact/](../src/compact/mod.rs)) is
not a web page. It is the same picture as the page's compact layout,
laid out by [Slint](https://slint.dev) from
[ui/compact.slint](../ui/compact.slint) and painted by Slint's software
renderer, with no WebView2, no GPU and no windowing library.

```
 runtime thread:  sampler tick ─▶ watch<Arc<Snapshot>> ─▶ forward task
                                                              │ posts WM_READINGS
                                                              ▼
 tray thread:     host.rs takes the readings while live
                  (static: PAUSED_TIMER, every 30 s)
                     │ view.rs sets the layout's properties
                     ▼
                  Slint marks what changed ─▶ on_stale ─▶ InvalidateRect
                     │ WM_PAINT
                     ▼
                  shell.rs: surface.rs's SoftwareRenderer paints the changed
                  part of a kept BGRX buffer; one SetDIBitsToDevice to screen
```

- **No windowing backend.** Slint is built with only `renderer-software`
  (see Cargo.toml), so winit and the GPU renderers are not compiled in.
  `surface.rs` gives Slint a `Platform` with a clock and the clipboard,
  installed once per thread, and a `WindowAdapter` that is only a size, a
  scale and a dirty flag. The renderer paints into pixels laid out as a
  Windows 32-bit bitmap, so `shell.rs` hands the buffer to GDI unconverted.
- **Paints on change.** Slint tracks which properties a frame read. The
  window is invalidated when one of them changes, which while it sits
  there is once per reading when live, and about once every 30 seconds
  when static (plus when service checks come back); the renderer then
  repaints only the changed regions. `Shell::keep_time` runs Slint's clock
  only while something moves (every 16 ms) or Slint has a timer due. The
  compact layout has no animations or timers of its own, but Slint's are
  per thread, so a switch sliding or a text cursor blinking in Settings
  keeps this window's clock running too.
- **Minimised**, readings still go into the sparklines' history (every
  reading when live, one every 30 seconds when static), service checks
  pause, and nothing is laid out or painted. Restored, it shows the newest
  readings and checks the services at once.
- **Readings without JSON.** The sampler keeps its newest `Snapshot` in a
  `watch` channel beside the JSON cache. A task on the runtime thread,
  spawned through `compact::Feed` and aborted when the window closes, posts
  the window `WM_READINGS` per reading, and the window reads the snapshot
  itself. A second watch forwarder relays `UpdateManager` changes
  (`WM_UPDATE`) to drive a slim top update banner (hidden in HUD mode and
  suppressed when a version is skipped) whose click opens Settings → About.
  A third watch forwarder subscribes to `AlertEngine::subscribe_revision()`
  and posts `WM_ALERTS`, driving a slim collapsible `AlertsPanel` banner
  (severity-tinted for critical, warning, or muted snooze states; hidden in
  HUD mode) and an expandable incident drawer (up to 6 incidents, active
  first then newest resolved, showing peak vs threshold, duration, and
  top-3 onset processes) with one-click **Mute 30m / 2h / Resume** buttons.
  `WM_ALERTS` still refreshes while metrics are paused so active breaches
  and snooze actions never appear frozen. Clicking a Windows sustained-alert
  balloon (`NIN_BALLOONUSERCLICK`) invokes `compact::show_alerts`, which
  opens or restores the compact window, exits HUD mode if active, and
  expands the Alerts drawer.
  A fourth watch forwarder relays public server `Status` changes
  (`WM_SERVER_STATUS`) to drive a quiet 7 px status dot in `TitleBar`
  beside the Vigil mark (green while serving, muted grey when stopped, red
  on error; kept interactive via `bar::part_at_excluding` while the
  surrounding bar drags). Its hover tooltip includes the listen address and
  live WebSocket count (`active_ws`, also updated when readings arrive even
  while paused), and clicking it opens the public dashboard in the default
  browser when serving (after `link_to_open` validation) or Settings
  otherwise. Transient feedback toasts (`toast-text` / `toast-error`,
  auto-cleared by a one-shot `TOAST_TIMER` after 2.5 s) confirm actions such
  as copying diagnostics, copying process info, or rechecking services in
  both compact and HUD modes.
  A fifth watch forwarder subscribes to `ProbeRunner::subscribe_revision()`
  and posts `WM_PROBES_REV`, keeping the HUD strip's auto-hiding Alert /
  Degraded Service indicator dot live whenever background probe sweeps or
  `/probes` calls complete without extra polling or rebuilding hidden
  compact service rows in HUD mode.
  Service checks run on the runtime thread through the shared
  `Arc<ProbeRunner>` (15 s TTL single-flight cache, reading the settings file
  on the blocking pool), once on opening and then every 30 seconds while checks
  are configured (disarming `SERVICES_TIMER` whenever the list is empty so
  fresh installs incur zero idle polling; in HUD mode only when cached probes
  are stale), and
  come back over a channel and `WM_SERVICES`. The layout's buttons post
  `WM_ASKED` with an `Ask` (minimise, full dashboard, Settings, live/pause
  toggle, Alerts drawer toggle, HUD alert-dot jump to Alerts/Services, quick
  alert snooze/resume, server status,
  diagnostics copy, manual service recheck, context menus, process copy/locate,
  Task Manager launch, active GPU adapter selection, Disk I/O drawer toggle,
  sparkline span / temperature-mode switches, a link, the theme, or persisting
  look/sort state)
  rather than acting at once, because a press arrives while Slint is
  handling the mouse. The Services header includes a manual **Recheck** button
  (`Host.recheck-services` → `Ask::RecheckServices`; icon-only below 384 px and
  disabled as *Checking* while a sweep is in flight) that invalidates the probe
  cache and triggers a fresh sweep immediately. Each service row surfaces
  expiring HTTPS leaf certificates (`TLS Nd` warning ≤ 14 d, critical ≤ 3 d, or
  `TLS expired`; healthy certs > 14 d stay hidden, while expiring rows
  auto-surface even when Services is collapsed) and rolling `uptime_percent`
  badges (`>= 99%` normal, `< 99%` amber, `< 90%` red). Only `http://` and
  `https://` service rows are
  clickable (rows for `tcp://` checks carry a `TCP` badge and ignore clicks);
  a pressed link opens in the default browser only if it passes
  `link_to_open` (`config::is_web_address`).
- **Multi-GPU switcher, memory slots/swap, CPU sensor source, and expandable
  disks.** When `Snapshot.gpus` reports more than one readable adapter, the GPU
  card shows an inline `#N` active-adapter tag and expands into a clickable
  per-adapter drawer displaying every GPU's usage, VRAM, power draw / fan RPM,
  temperature, and meter; selecting an adapter updates the headline GPU card,
  the HUD strip's GPU/VRAM readout, and the GPU sparkline (persisted as
  `gpu_index` and `gpu_adapters_open` in `window.json`), while single-GPU
  machines remain unexpandable. The Memory card shows SMBIOS DIMM occupancy
  (`slots_used`/`slots_total`, e.g. `2/4 slots`) beside the module name and
  colours active swap usage against the 80% / 95% warning/critical bands. The
  expanded CPU drawer includes a footer naming the active `cpu.temp_source`
  (making CPU expandable even when a host reports a temperature sensor without
  per-core counters).
- **A card per disk.** The Disk cards are a list (`DiskRow` in the
  layout), one for each disk `view.rs` picks from the snapshot's `disks`:
  everything listed except what has no size, Linux's loop devices and a
  device already shown under another mount point. Each has a sparkline of
  its own reads and writes, kept by mount point so it stays with its disk
  when another is unplugged. A disk without its own `io` gets no rate and no
  sparkline, unless it is the only one shown, when the machine's `disk_io`
  stands in. A snapshot that lists no disks gets one card for the primary
  `disk` (keyed as `PRIMARY_DISK_KEY`). Clicking any Disk card that has I/O
  counters or a filesystem type expands an inline drawer (`disks_open` in
  `window.json`, capped at 32 keys) showing split Read/Write throughput, IOPS,
  `avg_await_ms`, `queue_depth`, and uppercase filesystem badge (populated only
  while expanded so collapsed 1 s ticks stay free). Rows are changed where they
  stand; only a different number of disks builds the cards again.
  When **Collapse extra drives** (`collapse_secondary_disks` in `window.json`)
  is enabled on a multi-drive host, only the primary disk renders as a full
  card while secondary drives collapse into an expandable **OTHER DRIVES**
  summary card (`+N drives`, combined used/total capacity, max utilisation %
  and band, aggregate throughput, and lazy inline per-drive rows persisted via
  `secondary_disks_open`).
- **Customisable card visibility & auto-fit height.** Every compact card
  (`Platform`, `CPU`, `GPU`, `Memory`, `Disks`, `Network`, `Battery`,
  `Services`, and `Top Processes`) can be shown or hidden individually via
  Settings → Connections → *Compact window* or the compact chrome context menu
  (`Cards ▸`), persisted in `window.json` (`hide_*` flags omitted when shown).
  `TrendBar` hides automatically when no sparkline-bearing card is visible,
  hiding Top Processes drops `SamplerDemand::set_compact_processes(false)` for
  30-tick dormant process scanning, and hiding every card displays a fallback
  card with a one-click **Show all cards** action. Enabling **Auto-fit window
  height** (`auto_fit_height`) resizes the compact window vertically via
  `frame::resize_client_height` and `snap::fit_height_rect` whenever cards or
  drawers expand or collapse (growing upward when docked near the bottom edge
  of the work area or above a bottom taskbar in flyout mode, clamping to
  monitor bounds, and preserving manual height edits between layout changes).
- **Single-click tray toggle & anchored tray flyout.** In `tray.rs`,
  `tray_single_click` switches the notification-area icon from double-click
  open to single-left-click toggle (`NIN_SELECT` / `NIN_KEYSELECT`, ignoring
  double-click bounce). Enabling **Anchored tray flyout** (`tray_flyout`)
  queries Explorer's icon bounds via `Shell_NotifyIconGetRect`, infers the
  host taskbar edge (bottom, top, left, right, or auto-hide, falling back to
  the notification-area corner when in overflow) through `snap::flyout_rect`,
  and docks the compact window at an 8 logical px gap without overwriting the
  user's floating `WindowKind::Compact` placement. With **Dismiss on focus
  loss** enabled (default on when flyout mode is active; stored as
  `flyout_keep_open` when disabled), `WM_ACTIVATE(WA_INACTIVE)` posts a
  deferred `WM_CLOSE` unless the window is pinned, in HUD mode, dragging, or
  hosting a popup menu, while `tray.rs` suppresses the matching `NIN_SELECT`
  so clicking the tray icon to dismiss an unpinned flyout never bounces it
  back open.
- **Top processes** are sorted by CPU, GPU or memory from the column
  headings, with the chosen order persisted in `window.json` (`process_sort`,
  omitted when `cpu`). The GPU column shows whenever a process in `processes`
  or `processes_by_cpu` carries a GPU share, but its heading is a sort
  heading only while the snapshot's `processes_by_gpu` is not empty;
  without that list it is plain text (`SortHeading`'s `enabled`) that
  doesn't light up or take a press, as on the web page. A GPU order
  chosen earlier falls back to CPU while the list is missing.
  Left-clicking any process row toggles an inline detail drawer (keyed by
  collector `raw-name` so expansion follows the process across 5-second
  rescans) showing PID, username, grouped instance count, up to five
  in-memory `member_pids` (kept on `Process` / `ProcessCpu` with
  `#[serde(skip)]` so HTTP and WebSocket JSON stays unchanged), and
  read-only **Copy**, **Locate**, and **Task Mgr** action pills.
  Right-clicking a process row (or its expanded drawer) opens a native Win32
  `TrackPopupMenu` with strictly read-only inspection actions: *Copy name*,
  *Copy PID*, *Copy name & PID*, *Open file location* (querying
  `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
  `QueryFullProcessImageNameW` with fallback across `member_pids` and
  selecting the `.exe` in Explorer via `ILCreateFromPathW` +
  `SHOpenFolderAndSelectItems`, greyed out when unreadable), and *Open Task
  Manager* (`GetSystemDirectoryW` → `Taskmgr.exe` via `ShellExecuteW`).
- **Hover tooltips, chrome context menus, shortcuts and scrollbar.**
  Every icon-only button in `TitleBar` and `HudBar` exposes a pure reactive
  hover tooltip (integer-pixel snapped, clamped inside window margins, and
  taking priority over active toasts in `HudBar`; `HudBar` also shows an
  amber paused dot and border tint while paused). Right-clicking the
  compact title bar or HUD strip (`WM_NCRBUTTONUP` on `HTCAPTION`,
  `WM_RBUTTONUP` on chrome controls, or keyboard `Shift+F10` / `VK_APPS`
  `WM_CONTEXTMENU`) opens a native Win32 `TrackPopupMenu` for Pin, HUD mode,
  Click-through HUD (annotated with its live global hotkey when registered),
  *Hide from taskbar & Alt+Tab* (in HUD mode), **Snap to ▸** (six monitor
  work-area anchors in HUD mode), **Opacity ▸** (`100%`–`60%` plus *Brighten
  on hover* in HUD mode), **HUD segments ▸** (`Temperatures`, `GPU VRAM`,
  `Network`, `Disk I/O`, `Battery`), **Sparklines ▸** (`1 minute`, `5 minutes`,
  `15 minutes`, and `Temperature curves` in compact card mode), **Theme ▸**
  (`Dark`, `Light`, `Auto (Dark/Light)`), **Temperature unit ▸**
  (`Celsius (°C)`, `Fahrenheit (°F)`), Pause/Resume, Recheck services,
  Copy diagnostics
  (reusing `diagnostics::build_markdown`), Full dashboard, Open in browser
  (greyed when not serving), Settings, and Hide to tray. Both popup menus
  guard against re-entrancy (`menu_open`), release all `RefCell` borrows
  before `TrackPopupMenu`, and re-check window liveness before acting.
  [shortcuts.rs](../src/compact/shortcuts.rs) maps `WM_KEYDOWN` to native
  shortcuts (`Esc`, `P`, `H`, `T`, `F`, `Ctrl+,`, `Ctrl+Shift+C` in both
  modes; `Space`, `R`, `1`/`2`/`3` and Numpad `1`–`3` for sparkline spans, `M`
  for Load/Temps curves, `Up`, `Down`, `PageUp`, `PageDown`, `Home`, `End` in
  compact card view), flushing `surface::tick()` before keyboard scrolls and
  clearing stale hover state when content scrolls out from under a
  stationary cursor. When cards overflow vertically, the 8 px right page
  margin hosts an interactive draggable scrollbar supporting thumb drag and
  track click-to-jump with automatic clamping when content shrinks.
- **Interactive sparklines.** `view.rs` keeps up to 900 timestamped readings
  per series (15 minutes at 1 s), seeded from `HistoryStore::tail(900)` on
  open, pause-to-resume, and static 30 s refreshes (including internal
  `#[serde(skip)]` secondary-GPU usage and temperature rings), and appended in
  O(1) on live ticks. A slim 22 px `TrendBar` between Platform and CPU provides
  a `1m` / `5m` / `15m` span selector (`spark_span`) and a conditional
  `Load` / `Temps` toggle (`spark_temps`, hidden when neither CPU nor the
  selected GPU has temperature history; single-sensor hosts fall back to Load
  per card rather than drawing a blank curve). For 5 m and 15 m spans,
  `spark.rs` decimates curves with min/max buckets bounded to 60–160 vertices
  against logical width so spikes stay crisp and software rendering stays fast.
  Each card renders its secondary curve (Network TX), soft vertical fade tint,
  and primary antialiased monotone curve through one `pure` callback
  (`Charts.render` → `spark::render`) into a native-DPI RGBA bitmap, avoiding
  SVG reparsing and ensuring exact partial dirty-rect clipping under Slint's
  `ReusedBuffer` software renderer whenever the hover crosshair moves across a
  sparkline. Hovering any sparkline invokes `Charts.cursor` and
  `Charts.inspect` over the full undecimated visible window to paint a 1 px
  vertical crosshair, 4 px curve dot(s), and a pixel-snapped floating readout
  pill (`value`, relative sample age, `avg · peak`) that flips below near
  `TitleBar` and clears on pointer exit, scroll, `forget-pointer()`, or HUD
  transitions. The layout knows each series by a number that `Series::index`
  gives it: 0 CPU, 1 memory, 2 all disks' I/O, 3 sent, 4 received, 5 GPU, 6 CPU
  temperature (sparse), 7 GPU temperature (sparse), 100 + n for the n-th Disk
  card, and -1 for none. A new series needs a number on both sides.
- **Size.** The first time, it opens at 420×608 (pixels at 100% scaling),
  52 taller with a GPU, 61 taller with a battery, and 61 taller for each disk
  card after the first (counting up to four), scaled for the display and
  centred on the primary display's work area; after that, where
  `window.json`'s `place` says. It
  can't be made smaller than 360×300 and has no maximise box: where other
  windows have Maximise, its button opens the full dashboard. The wheel
  scrolls 48 layout pixels a notch.
- **The frame** is shared with the other windows
  ([frame.rs](../src/frame.rs)): `WM_NCCALCSIZE` removes the title bar,
  `apply_chrome` sets DWM immersive dark mode and a subtle theme-matched
  window border colour (`#1f1f26` dark, `#dcdce2` light),
  `set_topmost` toggles `HWND_TOPMOST`, `track_bounds` enforces minimum size
  and fixed HUD client height (including native side/bottom border insets),
  and `resize_for_mode` / `resize_hud_width` transition cleanly between
  Compact and HUD placements on the window's current monitor while widening
  any saved or live HUD strip that is narrower than its enabled segments need. `WM_NCHITTEST` is answered in
  `Shell::handle_with_mode`: Windows answers first, so the side and bottom
  borders stay its own, and where it says client area,
  [bar.rs](../src/native/bar.rs) decides — the top 4 layout pixels resize in
  compact mode while the bare bar drags, and in HUD strip mode (`hud_part_at`)
  vertical edges are disabled while left/right edges resize horizontally and
  everything left of the controls drags.
- **Always-on-top pin, HUD overlay and magnetic snapping.** The pin button in
  the title bar (`Ask::Pin`) toggles `HWND_TOPMOST` and saves `always_on_top`
  in `window.json`. The compress/expand buttons (`Ask::EnterHud` /
  `Ask::LeaveHud`) persist the outgoing mode's `WindowPlace`, flip `hud_mode`,
  and resize into the 36-logical-px horizontal HUD strip or back to the
  vertical card stack. In HUD mode, `HudBar` renders CPU, GPU and RAM with
  subtle 2 px coloured utilisation underline bars (`HudMetric`) at zero extra
  horizontal width, optional **Temperatures**, **GPU VRAM** (e.g. `2.6/8G`),
  **Network**, **Disk I/O** and **Battery %** (with charging bolt glyph)
  segments that hide monotonically right-to-left when manually narrowed, plus
  an auto-hiding clickable **Alert / Degraded Service dot** pill (`Ask::OpenAlerts`)
  whenever an alert is active or a service probe is slow/offline.
  Opt-in **Hide from taskbar & Alt+Tab** (`hud_hide_taskbar`) applies
  `WS_EX_TOOLWINDOW` (clearing `WS_EX_APPWINDOW`) strictly in HUD mode so the
  floating strip stays off the taskbar and `Alt+Tab` while remaining visible
  across Windows 10/11 virtual desktops, performing a single hidden swap on
  mode transitions to eliminate flicker.
  Configurable **HUD opacity** (`hud_opacity`, `60..=100`, live-previewed
  while dragging Settings' `OpacitySlider`), optional **Brighten on hover**
  (`hud_hover_brighten`, tracking both `HTCAPTION` and `HTCLIENT` without
  flicker), and **Click-through HUD** (`hud_click_through`) all drive
  `frame::apply_hud_overlay` (`OverlayStyle`), keeping `WS_EX_LAYERED` stable
  across hover and bypass transitions and restoring opaque interactive mode
  when leaving HUD mode. While click-through HUD is active, an 80 ms Win32
  timer (`CLICK_THROUGH_BYPASS_TIMER`) enables a zero-hook momentary
  `Ctrl+Shift` hover override (excluding `AltGr`, latching through drags,
  capture and popup menus, and clearing Slint hover state on re-lock), paired
  with a dedicated global hotkey (`HOTKEY_CLICK_THROUGH_ID = 2`, persisted as
  `click_through_hotkey`) and tray menu toggle.
  Both the HUD strip and the compact window handle `WM_MOVING` through
  `frame::snap_moving` and `native/snap.rs`, gently snapping visible DWM
  frame bounds (`DWMWA_EXTENDED_FRAME_BOUNDS`) to any monitor's work-area
  edges, corners and top/bottom horizontal centre (suppressed when holding
  `Shift` alone), alongside six quick *Snap to* context-menu actions
  (`frame::snap_to_anchor`). While in HUD mode (or minimised/closed), the
  compact window marks `SamplerDemand::set_compact_processes(false)`. The
  tray's show/hide global hotkey (`WM_HOTKEY` id 1) calls `compact::toggle`
  and its click-through hotkey (id 2) calls `compact::toggle_hud_click_through`.
- **Shared with Settings.** Everything above that isn't about readings is
  in [src/native/](../src/native/mod.rs) and frame.rs: `surface.rs`,
  `bar.rs`, `keys.rs`, `clipboard.rs`, and `shell.rs`, the
  Win32 window with its painting, mouse, keyboard, hit testing and clock.
  `host.rs` here keeps a `Shell` and answers only the messages that are
  the compact window's own.
- **Painting the layout.** Shared Slint components use solid surfaces
  from `Theme`. The mark is a set of flat violet faces. `spark.rs`
  rasterises each sparkline's curves and vertical fade tint at physical pixel
  resolution (scaling vertical padding and stroke widths with `Charts.scale`
  so dense displays stay razor-sharp). The
  compact window’s title bar uses the mark and controls (including the
  Live/Pause toggle pill), and the Settings
  title bar reads **Settings**. On `WM_SETCURSOR`, the compact window shows
  the pointing hand over the title-bar server status dot, the HUD alert /
  degraded-service dot pill, the Alerts banner
  header and quick mute/resume pills, `TrendBar` span and Load/Temps chips,
  expandable CPU, multi-GPU (and adapter rows), Disk I/O, and Network cards, the
  update banner, service links, the Services header and manual Recheck button,
  "View all", enabled process sort headings, process rows, and inline process
  action pills. The expandable CPU per-core grid, multi-GPU adapter drawer,
  Disk I/O drawers, and per-interface network list
  skip model updates while collapsed (populating immediately from the cached
  snapshot when clicked open). While minimised, restoring catches up
  with the latest reading only when live or when the 30 s static timer
  marked readings stale.
- **Fonts and icons** are built in: Montserrat, IBM Plex Mono and Lato
  ([ui/fonts](../ui/fonts/README.md), Open Font License), imported once in
  [ui/common.slint](../ui/common.slint), and outlines from Font Awesome
  Free 7.2.0 ([ui/icons.slint](../ui/icons.slint), CC BY 4.0), apart from
  the graphics card, which is Vigil's own (the same outline is in the web
  dashboard). The Windows mark and the Vigil logo are Vigil's own paths.
- **Theme and live.** The theme button in the bar (or key `T`) cycles
  **Dark → Light → Auto** (`Host.set-theme-mode` → `Ask::Theme` →
  `apply_theme_mode`), while the chrome context menu's **Theme ▸** submenu
  and Settings' **Theme** picker select `Dark`, `Light`, or `Auto` directly.
  Changing theme mode resolves the active palette against Windows'
  `AppsUseLightTheme` (in `Auto` mode), updates Slint `Theme.dark`, saves
  `window.json`, refreshes DWM window chrome, and notifies both the full
  dashboard's page (`window::set_theme`, a `vigil:theme` event with
  `{ mode, active }`) and Settings (`settings::theme_changed`). When the
  page's own 3-way selector or `T` shortcut is used, `compact::theme_changed`
  keeps Compact and Settings in sync and persists `window.json` even while
  Compact is closed. When Windows broadcasts `WM_SETTINGCHANGE`
  (`ImmersiveColorSet`), `tray.rs` deduplicates repeated notifications and
  notifies `compact::system_theme_changed`, `settings::system_theme_changed`,
  and `window::system_theme_changed` so all open surfaces flip live while in
  `Auto` mode. The
  compact title bar also exposes a clickable Live/Pause freeze toggle
  (`Host.set-live` → `Ask::Live`, also toggled with `Space` while in compact
  card mode): a green bolt icon when following readings live, switching to
  an amber `PAUSED` pill (or compact amber pause icon below 390 logical px)
  when paused. Pausing resets the 30-second `PAUSED_TIMER` so readings
  freeze immediately without an instant stale refresh; resuming catches up
  from the latest snapshot right away. Toggling live/pause from the compact
  window notifies Settings (`settings::live_changed`), and toggling **Live
  readings** on Settings' Connections tab updates the compact window
  (`compact::set_live`), keeping both surfaces in sync. Theme, live state,
  always-on-top pin, display temperature unit and HUD mode are kept in
  `window.json` (`theme`, `light`, `temp_unit`, `paused`, `always_on_top`,
  `hud_mode`). Changing temperature unit (`TempUnit::Celsius` /
  `TempUnit::Fahrenheit`) from Compact's **Temperature unit ▸** menu,
  Settings' **Temperature unit** picker, or the web dashboard's `°C`/`°F`
  toggle converts CPU, GPU, drive, HUD, tray tooltip, and Temps-mode
  sparkline/chart displays immediately (widening the HUD strip if needed for
  three-digit `°F` readings) while keeping snapshots, history rings,
  Prometheus gauges, alerts, diagnostics, and `temp_thresholds` canonical in
  `°C`.
- **Kept in step with the page.** `view.rs` words every figure as
  `web/src/components/compact/` does (units, uptime, the 800 ms "slow"
  threshold, the temperature colours), `spark.rs` draws `SparkLine.vue`'s
  curve (a port of d3's `curveMonotoneX`), and `common.slint`'s `Theme`
  follows the web palette. Both use the utilisation (`usage_thresholds`) and
  temperature (`temp_thresholds`) thresholds supplied in each snapshot
  (inclusive `>=`) to colour metric values, temperatures and meters.
- **Tests.** `tests.rs` draws the window headlessly on every platform and
  checks pixels (`VIGIL_PREVIEW_DIR` saves the pictures). On Windows,
  `host.rs` also has a test that opens the real window with made-up
  readings, paints it, sends it the mouse and closes it. See
  [Tests](#tests) for the rest.
- **Licence.** Slint is used under its royalty-free licence, whose
  condition is the "Made with Slint" badge on the project's public page
  (it is in the README). Vigil's own code stays MIT.

## The Settings window

Settings ([src/settings/](../src/settings/mod.rs),
[ui/settings.slint](../ui/settings.slint)) is the second window drawn
this way: the web Settings page's sections as tabs (Server, Connections,
Logs, Checks, Alerts, About), as wide as the compact window and in its style. The
first time, it opens at 420×480 (pixels at 100% scaling), centred on the
primary display's work area as the compact window is, then moved 40 pixels
right and down so it doesn't sit squarely over it; it can't be made smaller
than 360×320 or maximised. It needs no WebView2 and no private
listener, but it does need `compact::Feed`, whose runtime `Handle` runs its
jobs; without one the tray opens the settings file instead.

```
 tray thread                                         tokio runtime
 ┌────────────────────────────────────────┐          ┌──────────────────────┐
 │ settings.slint ── press ─▶ view.rs     │          │                      │
 │      ▲                      │ Request  │          │                      │
 │      │ properties           ▼          │  spawn   │ Panel::change/server │
 │   view.rs ◀─ WM_FINISHED ─ host.rs ────┼─────────▶│   └─▶ Supervisor     │
 │      ▲                      │          │◀─ result ┤                      │
 │      └── once a second: Panel::status, │ (channel │                      │
 │          log::lines_after              │ + post)  │                      │
 └────────────────────────────────────────┘          └──────────────────────┘
```

- **One way in.** `Panel` ([control.rs](../src/server/control.rs)) is what
  Settings shows and changes: status, `change`, `server`, `open`,
  `test_alert`, update operations (`update_status`, `check_updates`,
  `start_update_download`, `cancel_update_download`, `install_update`,
  `set_update_prefs`, `open_update_folder`), and `quit`. The Settings window
  also subscribes to `UpdateManager` over `WM_UPDATE_CHANGED` so live download
  progress and state transitions repaint immediately on the About tab (with a
  violet dot on the About tab label whenever an unskipped update is ready or
  available).
  The window calls it directly; the `/control` routes are thin wrappers
  around the same calls. So a change is validated, applied and saved the
  same way whichever asked for it. As it opens, the window reads
  `settings.json` with `config::peek_settings`, which never creates, moves
  or rewrites the file (a missing one shows the defaults); a save goes
  through `Panel::change`, which reads it with `read_settings` and writes
  it. Three local desktop controls skip `Panel`: the **Compact window**
  controls on the Connections tab (`Live readings`, HUD segment toggles,
  *Hide from taskbar & Alt+Tab*, *Click-through HUD*, the continuous
  `60%–100%` `OpacitySlider` with live preview and capture-loss commit, and
  *Brighten on hover*, card visibility toggles, *Collapse extra drives*, and
  *Auto-fit window height*) go straight to the compact window
  (`compact::set_live`, `compact::set_hud_prefs`,
  `compact::preview_hud_opacity`, `compact::set_card_prefs`, kept in
  `window.json`), the Desktop & Tray controls on that tab update Windows
  sign-in startup (`desktop::set_startup_enabled`, HKCU Run), anchored tray
  flyout behaviour (`compact::set_flyout_prefs`), and live tray state
  (`tray::set_tray_meter`, `tray::set_tray_single_click`, `tray::set_hotkey`,
  `tray::set_click_through_hotkey`, kept in `window.json`), and the About
  tab's links open in the browser only when they start with `https://`.
- **The rules are the page's.** `form.rs` works out, for each form, what
  differs, what is wrong, and the JSON to send, with the page's wording; a
  check's address must pass `config::is_probe_address` (`http://`, `https://`
  or `tcp://host:port`) and any non-empty `expected_status` must pass
  `config::parse_expected_status` on HTTP/HTTPS checks only, and an optional
  `api_token` must contain cookie-safe
  printable ASCII up to 256 characters, as in `Settings::validate`. The server
  form is compared with the address and port a start would use (the
  supervisor's `Status`, so a `--address` or `--port` counts); the others with
  the saved settings. An untouched server form follows changes made elsewhere,
  from the tray or a Restart. The layout asks for those verdicts through `pure`
  callbacks, so they are worked out again exactly when a field or the saved
  state changes.
- **Nothing blocks the tray thread.** A press becomes a `Request`, which
  the window is posted (a press arrives in the middle of Slint handling
  the mouse). Changes and server actions wait on the supervisor on the
  runtime thread and come back over a channel and a posted message
  (`WM_FINISHED`); opening a file or folder is done at once. Each section
  does one job at a time and its buttons are disabled while it is busy. A
  success note goes after 4 seconds; an error stays. Quit asks first, and
  leaves About busy, as the window goes with Vigil. Saving the checks has
  the compact window run them again at once (`compact::services_changed`).
- **Once a second** the window shows the supervisor's status and the new
  log lines. That is skipped while it is minimised and done at once when it
  is restored.
- **Theme and temperature unit.** Settings offers a 3-way **Theme** picker
  (`Dark`, `Light`, `Auto`) and a **Temperature unit** picker (`°C` / `°F`)
  under Connections → *Compact window* (reporting the live resolved Windows
  palette when `Auto` is active). It opens in the resolved theme and saved
  unit, and follows changes from Compact, the full dashboard
  (`settings::theme_changed`, `settings::temp_unit_changed`), and live
  Windows `WM_SETTINGCHANGE` theme flips
  (`settings::system_theme_changed`).
- **The log** is drawn a row at a time. `log.rs` folds the kept lines to
  the number of characters that fit (the font is fixed-width) and the
  layout asks only for the rows in view, so two thousand lines cost the
  same to draw as twenty. Scrolling up stops it following. The Logs tab's
  "Open log folder" button opens the folder that holds `app.log`
  (`log::log_dir`), not the file.
- **Typing.** The fields are Slint's own `TextInput` in a box
  ([settings.slint](../ui/settings.slint)). `shell.rs` passes on
  `WM_KEYDOWN` for the keys that type nothing and for Ctrl with a letter,
  and `WM_CHAR` for everything typed ([keys.rs](../src/native/keys.rs));
  with AltGr held it tells Slint that Ctrl and Alt are up for the length
  of the character, or Slint would take it for a shortcut. Copy and Paste
  reach the Windows clipboard through the `Platform`
  ([clipboard.rs](../src/native/clipboard.rs)). Slint has no way for a
  custom platform to set the pointer, so the layout counts the fields and
  links under it and the window shows the I-beam or the hand on
  `WM_SETCURSOR`. Both counts reset (`forget-pointer`) when hovered elements
  can disappear under the pointer (tab switches, check removal, scope
  changes, quit confirmation or list resets).
- **Tests.** `tests.rs` draws every tab headlessly, types into fields,
  presses buttons and checks what was asked for and what is shown
  afterwards. On Windows, `host.rs` opens the real window with a stand-in
  supervisor, checks which parts drag and resize it, edits a field with
  `WM_KEYDOWN` and `WM_CHAR`, has the server stopped from the other thread,
  and minimises it. Neither touches the settings file.

## Configuration

Everything Vigil keeps is under the user's home folder (`C:\Users\<you>` on
Windows; under systemd, the `HOME` of the unit's `User=`):

| File | Holds |
|---|---|
| `~/.vigil/settings.json` | the settings below |
| `~/.vigil/window.json` | Windows (and updater prefs on every platform): where the windows (including HUD strip) were, the private listener's port, the compact window's theme (`Dark`, `Light`, or `Auto`), display temperature unit (`°C` / `°F`), live mode, always-on-top pin, HUD mode, overlay/opacity/taskbar/segment preferences, card visibility, secondary-drive grouping, auto-fit height, anchored tray-flyout and blur-dismiss preferences, expanded panel states, tray meter, single-click tray toggle, global show/hide & click-through hotkey preferences, and updater preferences (`no_update_check`, `skipped_update`) |
| `~/.vigil/updates/` | Verified staged update downloads (`v<version>/vigil.exe`) and temporary `.part` staging files; pruned automatically on startup once superseded |
| `~/.vigil-logs/app.log` | the log |
| `%LOCALAPPDATA%\Vigil\WebView2` | Windows, builds with the full dashboard's window, once it has been opened: that window's WebView2 profile (its cache, and the page's `localStorage`, kept per origin: the theme, display temperature unit and the live/static mode) |

### settings.json

| Key | Default | Settings and `PUT /control/settings` accept | Applies |
|---|---|---|---|
| `address` | `"localhost"` | not empty | at once: the listener moves (while stopped, at the next Start) |
| `port_number` | `4500` | 1–65535 | at once: the listener moves (while stopped, at the next Start) |
| `max_ws_connections` | `20` | 0–10000 (0 turns every live dashboard away) | to new connections |
| `ws_push_interval` | `1.0` | 0.1–3600 seconds | from the next tick: the running sampler is retimed |
| `usage_thresholds` | CPU, memory, disk 80/95, GPU 85/95 | `cpu`, `gpu`, `memory` and `disk` pairs with `0 < warning < critical <= 100` | from the next sampler tick |
| `temp_thresholds` | CPU 75/90 °C, GPU 80/92 °C, disk 55/65 °C | `cpu`, `gpu` and `disk` pairs with `0 < warning < critical <= 150` | from the next sampler tick |
| `alerts` | enabled, desktop on, sustain 10 s, cooldown 300 s, no webhook, format `"auto"`, empty `webhook_authorization`, all 15 `rules` on | `enabled`, `desktop_notifications`, `sustain_seconds` (`1..=3600`), `cooldown_seconds` (`0..=86400`), empty or `http(s)://` `webhook_url`, `webhook_format` (`auto`, `generic`, `ntfy`, `discord`, `slack`), empty or printable-ASCII `webhook_authorization` up to 1024 chars without line breaks (redacted from `Debug`, logs and diagnostics), and optional per-rule `rules` booleans (`cpu`, `cpu_temp`, `gpu`, `gpu_temp`, `memory`, `swap`, `disk`, `disk_temp`, `disk_growth`, `battery`, `pressure`, `net_errors`, `probe`, `probe_slow`, `probe_tls`) | at once in `AlertEngine` (disabling alerts globally or turning off individual rules resolves their active incidents and clears pending timers/baselines immediately) |
| `probes` | `[]` (empty on fresh installs) | at most 50; each needs a name, an `http://`, `https://` or `tcp://host:port` target in any letter case (saved as typed), and an optional HTTP/HTTPS-only `expected_status` (up to 16 comma-separated 3-digit codes `100`–`599`, inclusive ranges like `200-299`, or classes `1xx`–`5xx`; omitted for default `200..=399`) | invalidates `ProbeRunner` cache immediately (clearing all checks empties cached results and resolves active probe incidents) |
| `probe_timeout` | `5.0` | 0.1–120 seconds | invalidates `ProbeRunner` cache immediately |
| `api_token` | `""` | empty or cookie-safe printable ASCII up to 256 chars (no spaces, `"`, `,`, `;` or `\`) | hot-reloaded at once; setting or rotating a non-empty token bumps `auth_epoch` and closes open public WebSockets with Close `1008` |
| `logging_enabled` | `true` | `true` / `false` | at once (with `RUST_LOG` set, to `app.log` only) |
| `log_level` | `"INFO"` | `DEBUG`, `INFO`, `WARNING`, `WARN` or `ERROR`, any case | at once, unless `RUST_LOG` is set |

How it is read ([config.rs](../src/config.rs)):

- At start, if `~/.vigil` doesn't exist, `load_settings` moves
  `~/.vigil-collector` into place, falling back to `~/.psmonitor` if the
  newer legacy folder is absent. It moves the whole folder, including
  `window.json` on Windows. It writes the defaults on first run and
  tolerates a UTF-8 byte-order mark (Notepad, PowerShell 5). Every
  key is optional. A file that can't be read or parsed is ignored as a whole
  and the defaults are used, so a typo never stops Vigil starting. Messages
  about it are returned as notes and logged once the tracing subscriber is
  up, since settings are read before logging can be configured.
- Later reads take one of two paths. `read_settings` is `load_settings`
  for callers that run after logging is up: it can make the same move and
  create the file, and logs a problem with the file on every call. A
  Restart (`Supervisor::restart`) uses it, and so does `Panel::change`,
  which lays the change over the file rather than over the settings in
  use. `peek_settings` only looks: it never creates, moves or rewrites
  anything, reads a missing file as the defaults, and logs a file it can't
  read or parse ("Failed to parse <path>: … — falling back to defaults")
  once, and again only when the problem changes or after a clean read.
  `/probes` (both listeners), the compact window's checks and
  `GET /control/settings` use it on the blocking pool
  (`peek_settings_off_thread`), and the Settings window as it opens.
- A hand-edited file is not validated. Unknown keys are ignored (`PUT`
  refuses them), the sampler clamps the interval to 0.1 s–1 day, the
  service checks hold the timeout to 0.1–120 s (`MIN_PROBE_TIMEOUT`,
  `MAX_PROBE_TIMEOUT`; a value that isn't a finite number means the
  default 5 s), and an unknown log level means `INFO`. An invalid numeric
  utilisation threshold pair takes the defaults for that metric.
- A change from Settings or the control API is merged, validated
  (`Settings::validate`), applied by the supervisor, and only then saved.
  `save_settings` writes `settings.json.tmp` beside the file and renames it
  over `settings.json`, so a crash can't leave a half-written file. If the
  save fails the change stays in use and the answer is a 500 ("…won't last
  past the next start").

Changing `ws_push_interval` (from Settings, or a Restart after editing the
file) retimes the running sampler: `Sampler::set_interval` sends the new
period on a `watch` channel the tick loop listens on. Nothing is rebuilt or
read again. The `SamplerState` (sysinfo handles, the Windows reader
threads, the SMBIOS and CPU-model reads) and the tick count carry on, so
the next rates are real and the process scan and disk re-scan keep their
place. The first tick at the new rate comes one new period after the last
tick, or at once if that time has already passed, never as a burst of
catch-up ticks. `PROCESS_SCAN_EVERY` (5) and `DISK_LIST_REFRESH_EVERY` (60)
count ticks, so they scale with the interval.

`usage_thresholds`, `temp_thresholds` and `alerts` can be edited in
Settings' **Alerts** tab, via partial updates on `PUT /control/settings`,
or directly in `settings.json`. The sampler publishes both `usage_thresholds`
and `temp_thresholds` in the shared snapshot for dashboard, compact window
and HUD colour bands, and passes all three directly to `AlertEngine` for
sustained-breach detection without disturbing the sampler's tick rate or state.

### window.json

Windows only, written by the tray copy and its windows; a file this version
can't read counts as empty.

| Key | Holds |
|---|---|
| `port` | the private listener's port, used again if it is free |
| `place` | the compact window's place (the name it had when it was the only window) |
| `hud` | the horizontal HUD strip's place, kept independently of `place` |
| `full` | the full dashboard's window's place |
| `settings` | the Settings window's place |
| `light` | `true` once the theme is `Light` (written only while true; kept alongside `theme` for backwards compatibility with older versions and legacy migrations) |
| `theme` | `"light"` or `"auto"` (`Auto` follows Windows' `AppsUseLightTheme` registry preference and live `WM_SETTINGCHANGE` broadcasts; omitted when `"dark"`) |
| `temp_unit` | `"f"` when temperatures display in Fahrenheit (omitted when Celsius; unknown values fall back to Celsius; snapshots, alerts, Prometheus, diagnostics, and thresholds stay canonical in `°C`) |
| `paused` | `true` while the compact window is static (written only while true) |
| `always_on_top` | `true` while the compact/HUD window is pinned above other windows (written only while true) |
| `hud_mode` | `true` while the compact window is collapsed into the 36 px HUD strip (written only while true) |
| `hud_click_through` | `true` when HUD strip click-through pass-through is enabled (written only while true) |
| `hud_hide_taskbar` | `true` when the HUD strip hides from the Windows taskbar and `Alt+Tab` via `WS_EX_TOOLWINDOW` (written only while true) |
| `hud_opacity` | configured HUD strip opacity percent in `60..=100` (clamped leniently on read; omitted when at the default `100`) |
| `hud_hover_brighten` | `true` when hovering an interactive HUD strip temporarily raises opacity to `100%` (written only while true) |
| `hud_hide_temps` | `true` when CPU/GPU temperatures are hidden in the HUD strip (written only while true) |
| `hud_show_vram` | `true` when the compact GPU VRAM readout is shown in the HUD strip (written only while true) |
| `hud_hide_net` | `true` when network rates are hidden in the HUD strip (written only while true) |
| `hud_show_disk` | `true` when the compact disk I/O pill is shown in the HUD strip (written only while true) |
| `hud_show_battery` | `true` when the compact Battery % readout (with charging bolt) is shown in the HUD strip (written only while true) |
| `hide_platform`, `hide_cpu`, `hide_gpu`, `hide_memory`, `hide_disks`, `hide_network`, `hide_battery`, `hide_services`, `hide_processes` | `true` when the corresponding compact card or panel is hidden (each written only while true) |
| `collapse_secondary_disks` | `true` when secondary drives collapse into an expandable **OTHER DRIVES** summary card beneath the primary disk (written only while true) |
| `secondary_disks_open` | `true` while the collapsed **OTHER DRIVES** summary drawer is expanded (written only while true) |
| `auto_fit_height` | `true` when the compact window automatically fits its height to visible cards and expanded drawers (written only while true) |
| `tray_flyout` | `true` when the compact window opens anchored above or beside the Windows notification area instead of at its floating `place` (written only while true) |
| `flyout_keep_open` | `true` when an unpinned tray flyout stays open on focus loss instead of dismissing (written only while true; default dismisses on blur) |
| `cpu_cores_open` | `true` while the compact window's CPU card per-core grid is expanded (written only while true) |
| `gpu_adapters_open` | `true` while the compact window's multi-GPU adapter drawer is expanded (written only while true) |
| `gpu_index` | selected GPU adapter index for the compact GPU card, sparkline and HUD strip (leniently deserialised; omitted when `0`) |
| `disks_open` | deduplicated array of expanded Disk card mountpoint keys (capped at 32 entries; omitted when empty) |
| `net_interfaces_open` | `true` while the compact window's Network card interface list is expanded (written only while true) |
| `services_open` | `true` while the compact window's Services panel is expanded (written only while true) |
| `processes_all` | `true` while the compact window's Top Processes panel is expanded to View all (written only while true) |
| `process_sort` | `"gpu"` or `"memory"` for Top Processes sort order (omitted when `"cpu"`, unknown values fall back to CPU) |
| `spark_span` | `"5m"` or `"15m"` for compact sparkline time span (omitted when `"1m"`, unknown values fall back to `1m`) |
| `spark_temps` | `true` when CPU and GPU compact sparklines display temperature curves instead of utilisation (written only while true) |
| `tray_meter` | `true` when the opt-in 8-step CPU/RAM tray meter icon is enabled (written only while true) |
| `tray_single_click` | `true` when a single left-click on the tray icon toggles Vigil instead of requiring a double-click (written only while true) |
| `hotkey` | canonical global show/hide hotkey chord such as `"Ctrl+Shift+V"` (omitted when empty) |
| `click_through_hotkey` | canonical global Click-through HUD hotkey chord such as `"Ctrl+Shift+X"` (omitted when empty) |
| `no_update_check` | `true` when automatic startup GitHub Releases checks are turned off (written only while true) |
| `skipped_update` | normalised version string (e.g. `"1.3.0"`) skipped for automatic update notices (omitted when unset) |

A place is `{x, y, width, height, maximized}`: the window's restored
rectangle in the pixels of Win32's `WINDOWPLACEMENT`, given back with
`SetWindowPlacement`, which also brings a window home from a display that
has gone. A place is ignored unless its width and height are both within
1–16384. The compact and Settings windows always save `maximized: false`;
only the full dashboard's window is maximised again.

### Logs

Logs go to stdout, to `app.log`, and to an in-memory buffer of the last
2000 lines, numbered, which is what Settings' Logs tab and
`GET /control/logs` read ([log.rs](../src/log.rs)). `app.log` is opened,
and emptied, only when logging is on: at start if `logging_enabled` is
true, else the first time logging is turned on, so a run that starts with
logging off leaves the last run's `app.log` as it was. After that, turning
logging off stops the writes but keeps the file open, and turning it on
again carries on in the same file without emptying it. It is emptied again
before a write would take it past 4 MiB.

With `logging_enabled: false` nothing is written to `app.log`, whatever
`RUST_LOG` says, and without `RUST_LOG` stdout and the buffer get nothing
either. `RUST_LOG`, when it is set and parses, is the filter for all three
in place of the settings' level, and the switch then decides only whether
`app.log` is written. Settings shows the level as locked
(`log_level_locked`).

### Environment variables

| Variable | Read by | Effect |
|---|---|---|
| `VIGIL_CONTROL_PORT`, `VIGIL_CONTROL_TOKEN` | `private_listener` in main.rs | Both set (a valid port, a token that isn't empty): the private listener, with the control API, runs on `127.0.0.1:<port>` with that token, on any platform and in any mode, in place of the window's own. `npm run dev` reads the same two to forward `/control` with the token (web/vite.config.ts) |
| `VIGIL_TRAY_CHILD` | `tray::mode` (Windows) | `1`: this process is the tray copy. Set by the launcher |
| `VIGIL_FIND_FREE_PORT` | `tray::find_free_port` (Windows) | `1`, with no `--port`: a taken or reserved port moves on to the next free one. Set by a double-clicked launcher |
| `VIGIL_FORCE_COLOR` | `log::init` (Windows) | Set to anything: the stdout log is coloured although stdout is a pipe. Set by the launcher when its console shows colour |
| `NO_COLOR` | `log` | Set to anything: no colour on stdout, and the Windows launcher doesn't set `VIGIL_FORCE_COLOR` |
| `RUST_LOG` | `log::init` | A valid `EnvFilter` directive replaces the settings' level; the switch then decides only whether `app.log` is written (see above) |
| `SystemDrive` | `metrics::disk` (Windows) | Which volume is the primary disk; `C:` if unset |
| `VIGIL_SKIP_WEB_BUILD` | build.rs | Set to anything: no npm; the existing `web/dist` is embedded, and the build fails if `web/dist/index.html` is missing |
| `SOURCE_DATE_EPOCH` | build.rs (Windows targets) | The year in the .exe's copyright line, for reproducible builds |
| `VIGIL_PREVIEW_DIR` | the compact and Settings tests | A folder, which must already exist, where they save what they draw as PNGs |
| `VIGIL_DISABLE_STARTUP_UPDATE_CHECK` | `updater::startup_update_check_disabled` | Set to `1`, `true`, `yes` or `on`: skips the automatic 5-second post-launch GitHub Releases check |
| `VIGIL_UPDATE_URL` | `updater.rs` | Overrides the GitHub Releases API URL (strictly GitHub HTTPS or loopback `http://127.0.0.1` / `http://localhost` for local testing) |
| `VIGIL_COLLECTOR_URL` | web/vite.config.ts | Where `npm run dev` forwards the API; `http://127.0.0.1:4500` if unset |

The dashboard's own build-time `VITE_*` values (build.rs sets
`VITE_APP_VERSION` to the crate version) are in
[the-dashboard.md](./the-dashboard.md).

## Tests

`cargo test` runs what the platform compiles; CI
([ci.yml](../.github/workflows/ci.yml)) runs it on `main`, `develop` and
pull requests across Linux, Windows and macOS, alongside `cargo fmt --check`,
clippy (warnings are errors), the Python packaging test suite
([test_package_release.py](../.github/scripts/test_package_release.py)), and a
release build smoke-tested via [smoke_test.py](../.github/scripts/smoke_test.py)
(`--version`, `/healthz`, `/system`, `/network`, `/history`, `/events`,
`/metrics`, `POST /worker`, the embedded dashboard, one fingerprinted asset,
and the `/control/status` 404 boundary), plus Linux `.tar.gz`/`.deb`
packaging (`dpkg -i` / `dpkg --purge`), `SHA256SUMS.txt` verification, and
Homebrew formula `ruby -c` validation. Release preparation
([release-pr.yml](../.github/workflows/release-pr.yml), driven by
[bump_version.py](../.github/scripts/bump_version.py)) bumps the version on
`release/next` and opens or updates a PR from `develop` into `main`; merging
into `main` triggers [release.yml](../.github/workflows/release.yml), which
builds `web/dist` once in `prepare`, compiles and smoke-tests native release
binaries in parallel across Windows x64 (`vigil.exe`), Linux `x86_64` and
`aarch64` (`.tar.gz` archives and `xz`-compressed `.deb` packages verified
live with `dpkg -i` / `dpkg --purge`), and macOS `arm64` and `x86_64`
(`.tar.gz` archives), generates and verifies a unified `SHA256SUMS.txt` plus
Scoop (`vigil.json`), Homebrew (`vigil.rb`, syntax-checked via `ruby -c`), and
WinGet (`vigil-v<version>-winget.zip`) manifests in `publish`, and atomically
publishes the GitHub Release. The dashboard's tests are in
[the-dashboard.md](./the-dashboard.md): CI runs its Vitest unit tests and its
Playwright smoke test (`npm run test:e2e`, in `web/e2e`, headless Chromium
with cached browser binaries), which answers every API call in the browser and
so needs no collector.

| Where | Runs on | Covers |
|---|---|---|
| `compact/tests.rs`, `settings/tests.rs` | every platform | draw the windows without a screen and check pixels; Settings' also type and press. `VIGIL_PREVIEW_DIR` saves the pictures |
| `compact/view.rs`, `compact/spark.rs`, `compact/shortcuts.rs`, `desktop.rs`, `settings/form.rs`, `settings/log.rs`, `native/{surface,bar,keys,clipboard,snap}.rs`, `ico.rs` | every platform | the wording, compact server status, multi-GPU rows/switching, expanded disk I/O, memory DIMM slots & swap bands, service TLS/uptime badges, HUD VRAM/share/alert-dot and process drill-down metadata, compact HUD rates, non-finite process guards, disk and 900-sample history rules, sparkline decimation, sparse temperature curves, native-DPI composited rendering and undecimated hover inspection, keyboard shortcut/modifier/HUD/auto-repeat mapping, magnetic monitor-edge/corner snapping, DWM inset maths and opacity-to-alpha conversion, hotkey parsing, startup command quoting, live tray tooltips, 8-step meter icon and badge rendering, form verdicts, log folding, pixel blending, hit-test parts (compact, status-dot exclusion and HUD), key mapping, bounded UTF-16 clipboard decoding, icon picking (including the real favicon.ico) |
| `compact/host.rs`, `settings/host.rs` | Windows | the real windows: open, paint, mouse, keyboard shortcuts/scrolling, HUD `WS_EX_TOOLWINDOW` / `OverlayStyle` opacity & bypass / `WM_MOVING` magnetic snapping / `snap_to_anchor`, context menu commands, process image lookup/sanitisation, keys (Settings, with a stand-in supervisor), close, and close again; which service links open (`link_to_open`) |
| `tray.rs`, `window.rs`, `frame.rs`, `native/shell.rs` | Windows | the menu's status words, tooltip, colour-code stripping, the menu's dot, `PendingUrl` coalescing, the sign-out wait (`ShutDown`); the page's words and theme script, theme canvas colour (`canvas_colorref`), coordinate packing, which links leave, closing again or mid-borrow, a quit while the control is made (`not_made`); the place check; position decoding, right-button capture and lost mouse capture (`WM_CAPTURECHANGED`, `WM_CANCELMODE`) |
| `sampler.rs`, `history.rs`, `systemd.rs` | every platform | the tick's range; the `Clock` taking on a new period (from the last tick, no burst, ending with its `Sampler`); `set_interval` passing on only real changes; the real sampler starting at an interval set while stopped, and retimed without starting again; `SamplerDemand` dormant/active wake-up rules; lazy `CachedJson` on-demand serialisation and generation reuse; `SamplerStats` EMA, self-footprint and `is_healthy` staleness window; `HistoryStore` ring capping (including CPU/GPU temperatures), per-mount alignment/pruning, single-disk zero-rate fallback and `f32` overflow clamping; `systemd::parse_watchdog_usec` |
| `supervisor.rs` | every platform | binds real `127.0.0.1` ports: stop and start, moving ports, a taken port leaving the server as it was, a live cap change, a CLI port holding until one is chosen, `run` answering commands; a server that stops by itself ending a run nothing else can end, and not one that stays up; in a searching copy, choosing the configured port or the one in use, and a new address keeping the port found; the same address by another name. It never starts the sampler |
| `alerts.rs` | every platform | sustained breach timing, recovery hysteresis, cooldowns, maintenance mute/snooze and wake-from-sleep grace, per-rule enable/disable gating and live incident/baseline clearing across all 15 rules, `AlertRules::any_probe_enabled()` background probe gating, swap/battery/PSI/network-error-burst/slow-probe/fast-fill-disk rules, top-3 process capture, webhook payload formatting (`generic`, `ntfy`, `discord`, `slack`), optional redacted `Authorization` header delivery (`dispatch` & `send_test`) and `TestAlertRequest` `Debug` redaction, probe outage & HTTPS TLS expiry rules (including keeping active TLS alerts open while an expired-cert HTTPS probe is down) |
| `diagnostics.rs` | every platform | privacy-safe Markdown snapshot rendering (token, webhook URL and authorisation header redaction, disk filtering/deduplication, failed HTTP status formatting, CPU process fallback) |
| `updater.rs` | every platform | SemVer 2.0.0 parsing and ordering, pinned HTTPS and redirect downgrade allowlist, `SHA256SUMS.txt` parsing (BOM/CRLF/GNU `*`/conflicting-entry rejection), multi-platform release asset selection (`vigil.exe` + unified `SHA256SUMS.txt` amidst Linux/macOS/package assets), install eligibility detection, verified `.new`/`.old` swap and automatic rollback, `.old`/staging cleanup, and end-to-end mock loopback HTTP checks (ETag `304`, rate limits, streaming download, PE + SHA-256 verification and mismatch rejection) |
| `.github/scripts/test_package_release.py` | every platform (Python `unittest`) | reproducible `.tar.gz` archives, Debian `.deb` staging (`systemd/vigil.service` adaptation, DEP-5 copyright, modes/mtimes, dynamic `readelf -V` `libc6 (>= ...)` detection, `dpkg-deb -Zxz` invocation), strict `SHA256SUMS.txt` parsing/generation, Scoop/Homebrew/WinGet manifest rendering & determinism, release-notes generation, and `smoke_test.py` payload/version validators |
| `server/mod.rs` (`bind_tests` & router tests), `server/auth.rs`, `server/control.rs`, `server/http.rs`, `server/metrics_export.rs`, `server/probes.rs`, `server/worker.rs`, `server/ws.rs` | every platform | `resolve_addr`, `browsable`, the port search, route-layered public auth, unauthenticated `GET /healthz` (200 ok / 503 stale, no dormant demand wake), and `DELETE /auth` cookie clearing; constant-time token matching, multiple `Cookie` headers, conditional `Secure` attribute, `Cache-Control: no-store`; `If-None-Match` / `ETag` `304` handling on `/system`, `/network` and static assets; the `Host` and `Origin` allow-lists, `control::guard` exercised end-to-end as axum middleware (disallowed/missing `Host`, `/control/session` cookie exchange, Bearer & cookie auth, CSRF `Origin` enforcement), `/control/alerts/snooze`, and `/control/update/*` preference/refusal paths; single-use worker ID generation, claiming and automatic expiry; WebSocket `Slot` reservation/demand accounting, `400`/`403`/`503` (worker ID preservation at capacity), live `WsSystemView` push loop, client close, `1001 Going Away` shutdown close, and `1008` auth-epoch rotation close; Prometheus 0.0.4 exposition (`vigil_build_info`, GPU power/fan, disk saturation/await/queue/per-mount rates, net errors/drops/speed, probe uptime, alerts snoozed, label escaping, orphan header prevention, duplicate label deduplication); `ProbeRunner` timeout clamping, single-flight coalescing & leader-cancellation wakeup, custom `expected_status` evaluation (`405` no-fallback & cache keying), `tcp://` & IPv6 probing, and X.509 ASN.1 `Validity.notAfter` DER parsing |
| `config.rs`, `log.rs` | every platform | `window.json` from older versions (including HUD strip toggles and `process_sort`), partial settings, `validate` (HTTP/HTTPS/TCP/IPv6 addresses, `expected_status` parsing/matching/forgiving deserialisation/TCP rejection, cookie-safe `api_token`, thresholds, per-rule `alerts.rules` and `alerts.webhook_authorization`), `is_web_address`, `is_probe_address`, `is_webhook_auth_valid`, `Debug` secret redaction, `merged` (including nested unknown-key rejection on `alerts.rules`), the BOM, `peek_settings` never writing, each settings problem logged once; the log file written only while logging is on, the log buffer's numbering, the level directive |
| `snapshot.rs` | every platform | the wire format: temperature 0, `gpu` null, `disks` and `io`, when `processes_by_gpu` and process `gpu` appear, and omission of internal `member_pids` |
| `metrics/` | every platform, except as noted | `temp_parse` (including corrupt-header overflow bounds), `gpu_counters` (multi-GPU ordering and counter sums), `gpu_linux` (multi-GPU `amdgpu` + Intel `i915`/`xe` idle-residency and `tile*` VRAM, runtime-PM wake re-seeding, awake `/dev/dri/*` node filtering, `hwmon` temp/power/`energy1_input`/fan, DRM `fdinfo` parsing/deltas/merge over a made-up `/sys/class/drm`, plus `#[cfg(unix)]` `/proc/<pid>/fd` scan), `gpu_macos` (Apple Silicon unified memory, discrete AMD & scaled Intel `GPU Core Utilization`, virtual-card omission, `CFData` decoding, `IOHID` GPU die temperature ranking, `IOReport` energy-to-watts & P-state active residency), `gpu_nvidia_linux` (PCI display filter, bus ID normalisation, temperature/power plausibility, NVML per-process sample aggregation), `smbios` (type, maker, speed MT/s, DIMM slots), `mem` (swap conversions), `cgroup` (Linux cgroup v2 `memory.max`, `inactive_file` and working-set calculation), `pressure` (`/proc/pressure` parser), `battery` (Windows status mapping and Linux sysfs/UPS/signed-current parsing), `disk` (block device stripping, macOS BSD disk/snapshot names & `IOBlockStorageDriver` await-without-busy counters, saturation/await/queue-depth computation, hwmon & Windows temperature descriptor parsing; one volume-counter test on Windows only), CPU brand tidying, per-core sanitisation and Unix temperature plausibility, uptime wording, `without_marks`, GPU memory, process list tie-breaking, instance counts, GPU ordering, direct `collect_top` / `collect_top_cpu` / `collect_top_gpu` / `detect_pss` coverage, `smaps_rollup` PSS parsing and streaming PSS top-N bound, network aggregate + per-adapter rates, link speeds and macOS `NET_RT_IFLIST2` framing/drop flags; on Windows, `gpu_windows` smoke, TDR recovery and memory-counter retry tests, and `temp_windows` WMI naming and empty-namespace fallback |

Nothing unit-tests `pdh.rs`.

## How to extend

**Adding a metric field:**

1. Add the field to the relevant struct in [snapshot.rs](../src/snapshot.rs),
   to the appropriate `*View` projection and to the `http_view()` /
   `ws_view()` constructors that fill them.
2. Decide what a platform that can't read it sends: a neutral value, `null`
   (`Option`), or nothing (`skip_serializing_if`). Add a serialisation test
   in snapshot.rs.
3. Compute it inside the matching `metrics/*.rs` collector. A value that
   never changes while the machine runs is read in `SamplerState::new`
   (at start, and again only after a failed tick); a source that is slow
   or can hang gets a reader thread of its own (as `gpu_windows.rs` and
   `temp_windows.rs` do).
4. Wire the call into [SamplerState::refresh](../src/sampler.rs).
   Decide whether it belongs in every-tick work or one of the slow tiers.
5. If it requires per-tick previous state (e.g., a counter delta), add a
   field to `SamplerState`.
6. Add it to the dashboard's types and store (`web/src/interfaces/`,
   `web/src/stores/system.ts`; see [the-dashboard.md](./the-dashboard.md)),
   to `compact/view.rs` if the native window shows it, and to the README's
   description of the payload.

**Adding an HTTP endpoint:**

1. Define the projection in [snapshot.rs](../src/snapshot.rs) if the response
   is a slice of the `Snapshot`.
2. If you want the lazy cache-then-serve pattern, add an `ArcSwap<CachedSlot>`
   slot and accessor method to [CachedJson](../src/sampler.rs) using
   `CachedJson::cached`.
3. Add a handler in [server/http.rs](../src/server/http.rs) that calls that
   accessor and returns `raw_json(...)`.
4. Register the route in `routes()` in [server/mod.rs](../src/server/mod.rs),
   so the public listener and the window's private one both serve it. Give
   it `.options(http::preflight)` like its neighbours: on the public
   listener the `CorsLayer` answers every `OPTIONS` itself, so the handler is
   reached only on the private listener, after `control::guard`. A route
   added to `server::router` alone would be missing from the window.
5. If the dashboard calls it, add the path to the `api` list in
   `web/vite.config.ts`, or `npm run dev` won't forward it.

**Changing the tick rate:**

`ws_push_interval` in `settings.json`, or the Connections tab in Settings.
The sampler clamps it to 100 ms – 1 day
([sampler.rs](../src/sampler.rs)); Settings accepts 0.1–3600 seconds. The
same value, as `AppState::push_interval_ms` (set by the Supervisor from the
sampler's interval), drives the WS push cadence and is re-read before each
frame ([ws.rs](../src/server/ws.rs)). A change applies from the next tick,
without a restart and without rebuilding the sampler's state (see
[Configuration](#configuration)).
