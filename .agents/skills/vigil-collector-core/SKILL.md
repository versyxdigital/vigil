---
name: vigil-collector-core
description: >-
  Use this skill when modifying Vigil's core backend layer: system metric
  collectors (src/metrics/), the Sampler tick loop and lazy JSON cache
  (src/sampler.rs), Snapshot wire views (src/snapshot.rs), history ring
  (src/history.rs), alert engine and webhooks (src/alerts.rs), HTTP/WebSocket/
  Prometheus/probe/control server (src/server/), Supervisor (src/supervisor.rs),
  settings or window.json (src/config.rs), logging (src/log.rs), self-updater
  (src/updater.rs), diagnostics (src/diagnostics.rs), or systemd notifications
  (src/systemd.rs).
---

# Vigil Collector Core

Follow this checklist when working on Vigil's `collector-core` layer. Keep
canonical structural maps in [docs/ARCHITECTURE.md](../../../docs/ARCHITECTURE.md),
[docs/the-sampler.md](../../../docs/the-sampler.md),
[docs/runtime-semantics.md](../../../docs/runtime-semantics.md), and
[docs/how-it-flows.md](../../../docs/how-it-flows.md) — read the relevant doc
before editing rather than guessing.

## Non-Negotiable Invariants

1. **Single-threaded Tokio runtime (`current_thread`)**:
   - Never block the runtime thread with sysinfo refreshes, disk scans,
     unbounded file I/O, or DNS lookups; offload via `spawn_blocking`
     (`config::peek_settings_off_thread()`, `server::resolve_addr()`, sampler
     ticks, updater filesystem/swap steps).
   - Never hold a `std::sync::Mutex` across an `.await` (deadlocks
     `current_thread` and fails clippy `await_holding_lock`).
   - Public telemetry handlers (`/system`, `/network`, `/history`, `/events`,
     `/metrics`, WS push loops) never call `sysinfo`; read cached `Snapshot` /
     `CachedJson` / `HistoryStore` / `AlertEngine` state only.
2. **Release builds set `panic = "abort"`**:
   - Never `unwrap()` or unchecked-index on external files, `/proc`, `/sys`,
     SMBIOS tables, WMI rows, PDH arrays, HTTP/WS inputs, or unsynchronised
     shared memory (HWiNFO/Afterburner can be read mid-write). Use `.get(..)`,
     `checked_*`/`saturating_*`, `.is_finite()`, and safe clamping (never pass
     unclamped/NaN floats to `Duration::from_secs_f64`).
   - Every `unsafe` block needs a clear `// SAFETY:` comment documenting
     pointer validity, bounds, alignment, and handle cleanup on all exit paths.

## Subsystem Traps & Procedures

### 1. Metrics, Sampler & `Snapshot` (`src/metrics/`, `sampler.rs`, `snapshot.rs`, `history.rs`)

- **Pick the cheapest refresh tier**:
  1. `OnceLock` (once per process: user, distro, kernel, Linux PSS/cgroup v2
     detection).
  2. `SamplerState::new()` (once per state build: cores, tidied CPU name,
     SMBIOS modules/slots).
  3. Dedicated OS thread with `Arc`/`Weak` (blocking or `!Send` handles such as
     Windows `cpu-temp`, Windows `gpu`, Linux `gpu-nvml`): always `drop` the
     upgraded `Arc` **before** `std::thread::sleep(...)` so dropping
     `SamplerState` terminates the worker cleanly.
  4. Slow tiers (processes/PSI every 5 ticks or dormant 30-tick throttle via
     `SamplerDemand`, battery every 15 ticks, disk list every 60 ticks).
  5. Fast tier (every tick: rate deltas, cheap point reads). Keep idle CPU near
     the ~0.23% single-core budget.
- **Cross-platform & hardware safety**:
  - Separate pure parsers into `#[cfg(any(<os>, test))]` helpers so `cargo test`
    exercises them on every OS. Keep all `#[cfg]` branches warning-free across
    Linux, macOS, Windows MSVC, and MinGW.
  - Always use `PdhAddEnglishCounterW` (non-English Windows locales). Check
    exact Win32 failure sentinels (`OpenFileMappingW` returns `NULL`, not
    `INVALID_HANDLE_VALUE`). Always close D3DKMT handles (`D3DKMTCloseAdapter`)
    and `FreeMibTable`; access flexible array members via `std::ptr::addr_of!`.
  - Never wake a sleeping discrete laptop GPU (`HYBRID_DISCRETE` on Windows,
    `power/runtime_status == "suspended"` on Linux; keep Linux NVML lazy via
    `dlopen("libnvidia-ml.so.1")`).
- **Wire & history contracts**:
  - Borrow into `HttpSystemView`, `WsSystemView`, and `NetworkView` without
    cloning vectors; preserve `serialize_temp` (`0.0` -> JSON `0`),
    `GpuByProcess` (`None` omits GPU process fields; `Some(empty)` emits `0.0`),
    and `usage_thresholds` / `temp_thresholds` stamped on both HTTP and WS views.
  - `HistoryStore` holds 900 columnar samples plus `#[serde(skip)]`
    secondary-GPU rings; record under a brief synchronous lock only.

### 2. Alerts, Probes, Updater & Diagnostics (`alerts.rs`, `probes.rs`, `updater.rs`, `diagnostics.rs`, `systemd.rs`)

- **Alerts**: keep threshold evaluation zero-syscall in the sampler path; honour
  hysteresis, cooldowns, maintenance snooze, and wake-from-sleep grace; dispatch
  webhooks asynchronously behind the bounded 8-permit `Semaphore` (redirects
  disabled, 10 s timeout); bump `subscribe_revision()` on state changes for the
  compact window.
- **Diagnostics**: redact `api_token`, webhook URLs, and credentials in both
  JSON and Markdown outputs.
- **Self-updater**: preserve the pinned HTTPS/redirect host allowlist, ETag/304
  caching, Windows PE header + constant-time SHA-256 verification against
  `SHA256SUMS.txt`, and atomic `.new`/`.old` swap with rollback on
  `spawn_blocking`.
- **Linux `systemd`**: `WATCHDOG=1` must stay gated on `SamplerStats::is_healthy`.

### 3. Settings, `window.json`, Supervisor & Server (`config.rs`, `supervisor.rs`, `server/`, `log.rs`)

- **Settings read modes**:
  - `load_settings()` (startup only) / `read_settings()` (`Restart`,
    `Panel::change`) may migrate legacy dirs and create defaults.
  - `peek_settings_off_thread()` (probes, `GET /control/settings`, native
    Settings open) must **never** create, migrate, or write files.
  - Strip UTF-8 BOM in `parse_settings()`, clamp hand-edited values at point of
    use, validate strictly in `Settings::validate()` (plain British-English
    sentences), and keep `Panel::change()` as the single write path (merge ->
    validate -> `Command::Apply` -> atomic `settings.json.tmp` rename).
- **Listener moves & rollback**: `Supervisor::apply()` / `move_to()` binds a new
  port before stopping the old listener and rolls back CLI overrides and port
  `search` state on failure.
- **Public vs private security boundaries**:
  - Register shared telemetry endpoints in `server::routes()` (with
    `.options(http::preflight)`), and add matching dev proxy paths in
    `web/vite.config.ts` if called by the Vue app.
  - Public listener honours optional hot-reloadable `api_token` (keeping
    `GET /healthz` unauthenticated) and explicitly returns `404` on `/control`
    and `/control/{*rest}`.
  - Private listener binds `127.0.0.1` with no CORS layer behind
    `control::guard` (`Host` allow-list, constant-time Bearer/cookie token check,
    `Origin` check on mutating cookie requests). Never weaken these guards.
- **WebSockets & shutdown**:
  - Preserve `Slot::try_reserve` CAS before `workers.claim` so a `503` leaves
    the worker ID reusable. Keep `biased;` in `push_loop`'s `select!`, re-read
    `push_interval_ms` each tick, and send Close `1001` when `closing` flips.
  - Tie per-run tasks to `closing` and respect shutdown timeouts (2 s WS drain,
    5 s public stop, 3 s private stop). Capture local `UtcOffset` once in
    `log::init()` before threads spawn.

## Verify & Sync Docs

1. Update `docs/the-sampler.md`, `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`,
   `docs/runtime-semantics.md`, and `README.md` in the same change (British
   spelling, `` ``name`` `` in Rust doc comments, no line numbers).
2. Propagate user-visible API or settings changes to `vigil-native-desktop` and
   `vigil-web-dashboard` (and `.github/workflows/ci.yml` if adding required
   top-level `/system` fields).
3. Run fast Rust verification (reusing `web/dist` when `web/` is untouched):

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
