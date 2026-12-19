# Runtime, Configuration, Security & Shutdown Invariants

Reference details for the `vigil-server-control` skill.

## 1. Concurrency Primitives Inventory

| Primitive | Location | Rule / Contract |
|---|---|---|
| `ArcSwap<Bytes>` | `CachedJson` (`sampler.rs`) | Single writer (sampler), lock-free readers (`/system`, `/network`, WS `push_loop`). Never copy JSON per client. |
| `tokio::sync::watch` | `closing` (per server run), `Status` (supervisor), `readings` (sampler), `period` & `usage_thresholds` (sampler) | Latest-value semantics; `closing` is sticky so WS loops notice shutdown even if not awaiting `changed()` when it flips. |
| `tokio::sync::Notify` | `Running.shutdown` (`notify_one`), `window_stop` (`notify_one`), sampler `stop` (`notify_waiters` + abort) | `notify_one` stores a permit so early stops are not lost; sampler `stop` uses `notify_waiters` so a reused `Sampler` never starts with a stale permit. |
| `tokio::sync::mpsc` (unbounded) + `oneshot` | `Supervisor` `Command` / `Reply` | Unbounded so non-async tray thread never blocks. `Supervisor::run` handles commands strictly sequentially; `main` drops receiver first on shutdown so queued/new `Panel::ask` calls fail immediately with `"Vigil is shutting down."` (HTTP 409). |
| `std::sync::Mutex` | `WorkerRegistry`, `log::BUFFER`, `log::FILE`, `config::PEEK_PROBLEM`, `gpu_windows::Latest`, `tray::ShutDown` | Never held across `.await`. Recover from poison (`into_inner`) where partial state is impossible. |
| Atomics | `active_ws`, `max_ws`, `push_interval_ms` (`Acquire`/`Release`); `cpu-temp` (`Relaxed`) | `Slot::try_reserve` uses explicit `compare_exchange_weak` (not `fetch_update`, deprecated in newer Rust; `try_update` unavailable on MSRV 1.95) and releases in `Drop`. |

## 2. Settings File Modes (`src/config.rs`)

| Function | Writes / Migrates? | Logging | Callers |
|---|---|---|---|
| `load_settings()` | Yes: migrates `~/.vigil-collector` (or `~/.psmonitor`) → `~/.vigil`, creates default `settings.json` if missing | Returns `Vec<Note>` (emitted after `log::init`) | `main()` startup only |
| `read_settings()` | Same as `load_settings()` | Logs immediately on every call | `Supervisor::restart()`, `Panel::change()` |
| `peek_settings()` / `peek_settings_off_thread()` | **Never** creates, migrates, or writes | Logs each distinct problem once (`PEEK_PROBLEM`), resets after a clean read | `/probes`, compact window probes, `GET /control/settings`, Settings window open |
| `save_settings()` | Atomic write to `settings.json.tmp` → `fs::rename` | Caller logs `"Settings saved"` or 500 error | `Panel::change()` only, **after** `Command::Apply` succeeds |

- UTF-8 BOM (`\u{feff}`) is stripped in `parse_settings()` so Notepad / PowerShell 5 edits parse cleanly.
- Hand-edited files tolerate unknown keys and out-of-range values:
  - `ws_push_interval` clamped by `sampler::tick_interval` to `0.1..=86_400.0` s (`NaN` → `0.1` s).
  - `probe_timeout` clamped by `probes::probe_timeout` to `0.1..=120.0` s (non-finite → `5.0` s).
  - `usage_thresholds` falls back per metric pair if invalid (`!(0.0 < warning && warning < critical && critical <= 100.0)`).
  - `log_level` unknown string → `INFO`.
- Settings UI / `PUT /control/settings` rejects unknown keys (`merged`) and strictly enforces `Settings::validate()` (port `1..=65535`, `max_ws_connections <= 10_000`, interval `0.1..=3600.0`, timeout `0.1..=120.0`, `MAX_PROBES = 50`, `is_web_address` case-insensitive `http://` or `https://`).

## 3. `Supervisor::apply` & `move_to` Rollback Rules (`src/supervisor.rs`)

- CLI flags (`--address`, `--port`) hold across `Restart` until Settings explicitly sets `address_set` or `port_set`.
- Double-clicked Windows tray copies start with `search = true` (walks up to `PORT_SEARCH = 100` ports past `AddrInUse` or `PermissionDenied` for Hyper-V/WSL reservations) without overwriting `settings.json`'s `port_number`.
- Choosing a port (`port_set = true`) ends `search` even if the server stays on the already-bound port. Changing only `address` keeps the port found by search.
- Moving to a different port binds the new port **before** stopping the old listener, so a busy port returns 409 and leaves the running server, CLI overrides, and `search` unchanged.
- Moving to a different address on the **same** port stops the old socket first and attempts to rebind the old address if the new bind fails; if both fail, the server remains stopped with `Status.error` populated and nothing saved.
- Resolving to the identical `SocketAddr` (`localhost` ↔ `127.0.0.1`) leaves the server running without dropping WebSockets.

## 4. Private Listener & `/control` Security Model (`src/server/control.rs`)

- Public listener (`server::router`): has `CorsLayer` (`Any`), explicitly returns `404` on `/control` and `/control/{*rest}`.
- Private listener (`server::private_router`): binds `127.0.0.1` only, has **no CORS layer**, separate `active_ws` counter and fixed `WINDOW_MAX_WS = 8`, runs behind `control::guard`:
  1. `Host` header must match `127.0.0.1:<port>`, `localhost:<port>`, or `[::1]:<port>` (case-insensitive) → else `403` (blocks DNS rebinding).
  2. `/control/session` validates `?token=` itself in constant time, sets `vigil_session=<token>; Path=/; HttpOnly; SameSite=Strict`, returns `303` to `/` or `/settings` (`Cache-Control: no-store`), or `401`.
  3. All other requests require constant-time token match via `Authorization: Bearer <token>` OR `vigil_session` cookie → else `401`.
  4. Mutating methods (`!GET/HEAD/OPTIONS`) authenticated by cookie (not Bearer) require `Origin` (if present) to be `http://` + one of the three allowed hosts → else `403` (CSRF defence).
- Error format: `{"error": "<sentence>"}` with codes `400` (invalid input), `401` (auth), `403` (Host/Origin), `404` (unknown action/target), `409` (cannot apply / shutting down / server stopped), `500` (applied in memory but failed to save or failed to launch system opener).

## 5. Logging Invariants (`src/log.rs`)

- Local `UtcOffset` is captured once in `log::init()` while single-threaded (Unix refuses `now_local()` once multi-threaded).
- `app.log` (`~/.vigil-logs/app.log`) is opened and truncated only when `logging_enabled` is `true` (at startup or on first toggle-on), and truncated again before exceeding `FILE_LIMIT` (4 MiB). Toggling off stops writes without closing the handle; toggling back on resumes without truncating.
- `RUST_LOG` (when set and valid) overrides `log_level` for stdout and the 2,000-line in-memory ring buffer (`log_level_locked = true`), while `logging_enabled` still gates writes to `app.log`.

## 6. Shutdown Order & Timeouts (`src/main.rs`, `src/supervisor.rs`, `src/server/mod.rs`)

1. `Supervisor::run` exits on signal, `Command::Quit`, or unexpected public-server exit when `!stays_up` (headless Linux/macOS/Windows `--foreground` exits `1` so systemd `Restart=on-failure` or launchd `KeepAlive` restarts it).
2. `drop(requests)` immediately fails queued/subsequent `Panel` commands with `"Vigil is shutting down."`.
3. Windows tray: `tray.close()` posts `WM_CLOSE` asynchronously (removes icon, closes windows, saves places).
4. `Supervisor::shutdown()`: stops public server (`Running.shutdown` → `closing = true` → WS Close `1001` → `WS_DRAIN_TIMEOUT = 2s` → `STOP_TIMEOUT = 5s` abort cap), then `sampler.stop()`.
5. Private listener: `window_stop.notify_one()`, 3 s timeout, then abort.
6. Windows tray: `drop(tray)` signals `ShutDown::finish()` (unblocking any `WM_ENDSESSION` wait, capped at `4.5s`) and joins the tray thread.
7. `main` returns `result`; Tokio runtime drops and joins remaining blocking-pool threads.
