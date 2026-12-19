---
name: vigil-metrics-pipeline
description: >-
  Use this skill when adding, modifying, debugging, or testing system metric
  collectors under src/metrics/, the Sampler tick loop or refresh tiers in
  src/sampler.rs, or the Snapshot wire views in src/snapshot.rs.
---

# Vigil Metrics Pipeline

Follow this runbook whenever changing how Vigil collects, caches, rounds, or
serialises host metrics. Every change must preserve Vigil's core producer
invariant: **one producer, zero per-request sysinfo calls, ~0.23% idle single-core
CPU, and zero panics on untrusted external sensor data**.

Read [Platform & Wire Contracts](./references/platform-and-wire-contracts.md) for
the exact `#[cfg]` matrix, rounding rules, `unsafe` invariants, and caching
tiers before editing code.

## Procedure

### 1. Place the metric in the right refresh tier

Choose the cheapest tier that matches the metric's semantics:

1. **Once per process (`OnceLock`)** — values that never change while the OS is
   running and survive a `SamplerState` rebuild (e.g. `user`, `distro`,
   `kernel`, Linux PSS capability).
2. **Once per `SamplerState::new()`** — hardware properties that do not change
   at runtime (e.g. logical `cores`, tidied `cpu_name`, SMBIOS memory modules).
3. **Dedicated background OS thread (`Arc`/`Weak`)** — any source that can hang,
   blocks on COM/WMI/PDH/D3DKMT, or holds `!Send` handles (e.g. Windows
   `cpu-temp` and `gpu` threads).
4. **Slow tier (`PROCESS_SCAN_EVERY` = 5 ticks, `DISK_LIST_REFRESH_EVERY` = 60
   ticks)** — expensive walks such as `/proc/*` process scans, per-core CPU
   frequencies, and mount-table re-scans.
5. **Fast tier (every tick)** — rate deltas (`cpu.usage`, `disk_io`,
   `disks[].io`, `network`) and cheap point reads (`mem`, per-mount usage,
   uptime).

> Never call `sysinfo` or OS metric APIs inside HTTP or WebSocket handlers.
> Remember that `Sampler::start` runs `SamplerState::new()` plus tick 0 (both
> slow tiers included) synchronously on the Tokio runtime thread, while every
> subsequent tick runs in `spawn_blocking`.

### 2. Design for cross-platform compilation and testing

1. Separate pure parsing and aggregation logic from OS calls. Put pure parsers
   in functions taking `&[u8]`, `&str`, `&[(String, f64)]`, or an injectable
   `&Path` and gate them with `#[cfg(any(<os>, test))]` so `cargo test` exercises
   them on Linux, macOS, and Windows alike.
2. Provide neutral fallbacks (`0`, `""`, `None`) for platforms that cannot read
   a metric, and keep every `#[cfg]` branch free of unused-import or dead-code
   warnings across Linux, macOS, Windows MSVC, and Windows MinGW (`clippy -D
   warnings` runs on all CI platforms).
3. If adding a Win32 API, add the exact required feature flag under
   `[target.'cfg(windows)'.dependencies]` in `Cargo.toml` and verify it compiles
   on MinGW as well as MSVC.
4. Keep `SamplerState: Send + 'static`. Any `!Send` handle (`PDH_HQUERY`,
   `WMIConnection`) must stay confined to a dedicated OS thread communicating
   via `Arc<AtomicU64>` or `Arc<Mutex<T>>` with a `Weak` reference in the worker
   loop (explicitly `drop` the upgraded `Arc` before sleeping!).

### 3. Enforce `panic = "abort"` and hardware safety

1. Release builds set `panic = "abort"`. Never `unwrap()` or index unchecked on
   external files, `/proc`, `/sys`, SMBIOS tables, WMI rows, PDH arrays, or
   shared memory (shared memory from HWiNFO/Afterburner is unsynchronised and
   can be read mid-write). Use `.get(..)`, `checked_add`/`checked_mul`,
   `saturating_sub`/`saturating_add`, and `.is_finite()`.
2. Write a `// SAFETY:` comment on every `unsafe` block documenting pointer
   validity, sizing, alignment, and handle-cleanup guarantees. Check exact Win32
   error sentinels (`INVALID_HANDLE_VALUE` vs `NULL`, `== 0` vs `!= 0`) and
   close/free handles on every exit path.
3. Always use `PdhAddEnglishCounterW` for Windows performance counters so
   non-English Windows locales work.
4. Never wake a sleeping discrete laptop GPU: respect `HYBRID_DISCRETE` on
   Windows and `power/runtime_status == "suspended"` on Linux.

### 4. Wire through `Snapshot`, views, and consumers

1. Add the field to `Snapshot` and its domain struct in `src/snapshot.rs`.
2. Decide its wire representation (exact `0` for missing temperatures via
   `serialize_temp`, `null` via `Option<T>`, or omitted via
   `#[serde(skip_serializing_if = ...)]`) and add/update unit tests in
   `src/snapshot.rs`.
3. Project it into `HttpSystemView`, `WsSystemView`, and/or `NetworkView` as
   appropriate (borrowed references — never clone vectors solely to serialise).
4. Wire it into `SamplerState::refresh()` in `src/sampler.rs`.
5. Propagate to consumers if user-visible:
   - Web dashboard types & store: `web/src/interfaces/SystemResponse.ts`,
     `web/src/stores/system.ts`, and `web/src/stores/__tests__/mock/system-response.ts`.
   - Native compact window: `src/compact/view.rs` and `ui/compact.slint`.
   - CI smoke test: `.github/workflows/ci.yml` (if adding a top-level required
     `/system` or `/network` field).

### 5. Update docs and verify

1. Update `docs/the-sampler.md`, `docs/ARCHITECTURE.md`, and `README.md` (API
   table / Platform notes) in the same change. Use British spelling, double
   backticks (`` ``name`` ``) in Rust doc comments, and never cite line numbers.
2. Run fast Rust verification (reusing existing `web/dist` when `web/` is
   untouched):

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

3. If you changed fast-tier work in `SamplerState::refresh()`, run
   `cargo run --release -- --foreground` for a minute and confirm idle CPU
   stays near the ~0.23% single-core budget.
