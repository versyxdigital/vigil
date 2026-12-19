---
name: vigil-server-control
description: >-
  Use this skill when modifying Vigil's HTTP or WebSocket server (src/server/),
  the Supervisor lifecycle (src/supervisor.rs), settings persistence or
  validation (src/config.rs), logging (src/log.rs), service probes
  (src/server/probes.rs), or the private /control API and Panel
  (src/server/control.rs).
---

# Vigil Server, Supervisor & Control API

Follow this runbook when working on Vigil's async server layer, configuration
pipeline, logging subsystem, or runtime supervision. Vigil runs on a
**single-threaded Tokio runtime** (`current_thread`), separates public
monitoring from private control, and guarantees that **failed changes leave
the running server untouched**.

Read [Runtime & Security Invariants](./references/runtime-and-security-invariants.md)
for the complete concurrency matrix, security boundaries, settings lifecycle,
and shutdown timeouts before making changes.

## Procedure

### 1. Respect the single-threaded runtime and zero-copy read path

1. **Never block the Tokio runtime thread** with network lookups, heavy disk
   reads, or sysinfo calls. Offload read-only settings loads with
   `config::peek_settings_off_thread()`, hostname lookups via
   `server::resolve_addr()` (`tokio::net::lookup_host`), and metric collection
   via the sampler's `spawn_blocking`.
2. **Never hold a `std::sync::Mutex` across an `.await`**. On `current_thread`
   that deadlocks the whole process (and clippy `await_holding_lock` rejects it).
   All five std mutexes in Vigil protect short synchronous critical sections and
   recover from poison where safe.
3. **Public telemetry handlers never call sysinfo or serialise snapshots**:
   `/system`, `/network`, and WebSocket push loops only `load()` pre-serialised
   `Bytes` from `ArcSwap<Bytes>` in `CachedJson`.

### 2. Adding or changing a setting (`src/config.rs` + `Supervisor` + `Panel`)

1. Add the field to `Settings` with `#[serde(default = "...")]` and update
   `Settings::default()` so partial or legacy `settings.json` files still parse.
2. Add user-facing validation in `Settings::validate()` (clear sentence with
   British spelling) and handle partial JSON merges in `Settings::merged()`.
   Remember: hand-edited files bypass `validate()` on load, so clamp or fall
   back safely wherever the value is consumed (never pass unclamped floats into
   `Duration::from_secs_f64` — it panics on negative/NaN/overflow and release
   builds abort on panic!).
3. Decide how the setting applies at runtime:
   - **Live without restart**: wire into `Supervisor::adopt()` (atomics,
     `Sampler::set_interval`, `Sampler::set_usage_thresholds`, `log::apply`).
   - **Per-request**: read via `config::peek_settings_off_thread()` (as
     `probes.rs` does), which never creates, migrates, or rewrites the file and
     deduplicates parse-error logs via `PEEK_PROBLEM`.
   - **Listener move**: handled through `Supervisor::apply()` / `move_to()`,
     which binds the new port before closing the old one and rolls back CLI
     overrides and `search` state on failure.
4. Keep `Panel::change()` as the **single path** for both the native Settings
   window and `PUT /control/settings`: merge over `read_settings()`, validate,
   apply via `Command::Apply`, and only write atomically (`settings.json.tmp` →
   rename) after the supervisor succeeds.
5. Update both Settings UIs if user-editable (`src/settings/form.rs`,
   `src/settings/view.rs`, `ui/settings.slint`, and
   `web/src/views/SettingsView.vue` + `web/src/interfaces/Control.ts`).

### 3. Adding or changing HTTP / WebSocket / Control routes

1. **Public + Private shared routes**: register in `routes()` in
   `src/server/mod.rs` (not just `router()`) with `.options(http::preflight)` so
   both the public server and the WebView2 private listener serve it. If the
   Vue dashboard calls it, add the path to `api` in `web/vite.config.ts` so
   `npm run dev` proxies it.
2. **Control routes (private only)**: register exclusively in
   `control::routes()` in `src/server/control.rs`. Never weaken `router()`'s
   explicit 404 on `/control` and `/control/{*rest}`, and never weaken
   `control::guard` (`Host` allow-list, constant-time token comparison, and
   `Origin` check on mutating cookie-authenticated requests).
3. **WebSocket sessions (`src/server/ws.rs`)**:
   - Preserve capacity-before-claim ordering (`Slot::try_reserve` CAS loop before
     `workers.claim`) so a `503` leaves the client's worker ID usable.
   - Keep `biased;` in `push_loop`'s `select!` so chatty clients cannot starve
     pushes, re-read `push_interval_ms` each iteration, and send Close `1001`
     (`going_away`) when `closing` flips.
4. **Spawned tasks & shutdown**: tie per-run server tasks to `closing` (which
   fires on Stop, Restart, Move, and Quit), and process-lifetime tasks to
   `Supervisor::shutdown` or `main`'s exit sequence. Never leak unbounded tasks
   or violate the 2 s WS drain / 5 s public stop / 3 s private stop budgets.

### 4. Update docs and verify

1. Update `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`,
   `docs/runtime-semantics.md`, and `README.md` in the same change (British
   spelling, double backticks in Rust comments, no line numbers).
2. Add or extend `#[cfg(test)]` tests in `config.rs`, `log.rs`, `supervisor.rs`,
   `server/mod.rs`, `server/control.rs`, `server/probes.rs`, `server/ws.rs`, or
   `server/worker.rs`.
3. Run:

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
