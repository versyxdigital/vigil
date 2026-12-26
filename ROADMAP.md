# Vigil Product & Engineering Roadmap

This document tracks prioritised features, compact desktop ergonomics, HUD strip
upgrades, telemetry parity, and platform improvements for **Vigil** (current
release: **v1.13.0**).

> **For contributors & AI coding agents:** Consult this roadmap before planning
> or scoping new feature work, work through prioritised milestones in order
> unless redirected, and keep item statuses, checkboxes, and release versions
> up to date as items move from planning to shipped releases.

## Status Legend

- `[ ]` **Planned** — Accepted into the roadmap; not yet started.
- `[~]` **In Progress** — Actively being designed, implemented, or verified on `develop`.
- `[x]` **Shipped** — Merged to `main` and released (annotated with `vX.Y.Z`).

## Architecture Layers

Vigil ships as one self-contained Rust binary organised across three surfaces:

- **`collector-core`** — Sampler, metric collectors, snapshot model, history ring, sustained alert engine, probe runner, HTTP/WebSocket/Prometheus API, config, diagnostics, and updater (`src/metrics/`, `src/sampler.rs`, `src/snapshot.rs`, `src/alerts.rs`, `src/server/`, `src/config.rs`, `src/updater.rs`).
- **`native-desktop`** — Software-rendered Slint compact monitor, 36 px HUD strip, native Settings window, Win32 frameless window chrome, tray icon, and global hotkey (`ui/`, `src/compact/`, `src/native/`, `src/frame.rs`, `src/tray.rs`, `src/desktop.rs`, `src/settings/`).
- **`web-dashboard`** — Embedded Vue 3 + TypeScript + D3 dashboard and WebView2 window bridge (`web/`, `src/window.rs`).

---

## 1. Deep Telemetry, Alerts, HUD Strip & Auth *(Shipped in v1.2.0)*

- `[x]` **Sustained Alert Engine, Incident Timeline & Webhooks** *(v1.2.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Zero-syscall sustained threshold breach evaluation with recovery hysteresis, cooldowns, top-3 process capture at onset (`GET /events`), Windows tray balloon notifications and status badge overlays, bounded async webhooks (ntfy, Discord, Slack, generic JSON POST), and the web dashboard `IncidentTimeline` drawer.
- `[x]` **Always-on-Top Compact Pin, 36 px HUD Strip & Tray Utilities** *(v1.2.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Always-on-top z-order pin, collapsible 36 px horizontal HUD strip with remembered placement, opt-in 8-step CPU/RAM tray meter icon, live tray hover tooltip, Start with Windows registry toggle, and configurable global show/hide hotkey.
- `[x]` **Extended Hardware Metrics, Prometheus Exporter & Public Auth** *(v1.2.0)*
  - **Target layers:** `collector-core`, `web-dashboard`
  - **Scope:** Multi-GPU collection (including lazy Linux NVML via `dlopen`), per-core CPU, drive temperatures, battery/AC status, Linux PSI, `tcp://host:port` probes with hourly-cached HTTPS leaf TLS expiry, 900-sample in-memory history ring (`GET /history`), lazy Prometheus `GET /metrics`, privacy-safe Markdown/JSON diagnostics export, and optional hot-reloadable `api_token` authentication.

---

## 2. Verified Self-Updater *(Shipped in v1.3.0 · Refined in v1.4.1)*

- `[x]` **In-App GitHub Releases Self-Updater** *(v1.3.0 · v1.4.1)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** ETag-cached GitHub Releases checks on launch and on demand, pinned HTTPS host allowlist, streaming download with live progress, Windows PE header and constant-time SHA-256 verification against `SHA256SUMS.txt`, atomic `.new`/`.old` swap with rollback and relaunch handoff, skip-version preferences, and non-intrusive update banners in Compact, Settings, Tray, and the web navbar.

---

## 3. Expandable Compact Drawers *(Shipped in v1.4.0)*

- `[x]` **Per-Core CPU & Per-Adapter Network Drawers** *(v1.4.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Expandable per-logical-core CPU utilisation grid and per-adapter network list (live receive/send rates, negotiated link speeds, and non-zero packet drop/error badges) in both the native Slint compact monitor and the web compact layout, skipped while collapsed for zero idle overhead and persisted in `window.json` / `localStorage`.

---

## 4. Interactive Charts, Smarter Alerts & Click-Through HUD *(Shipped in v1.5.0 · Refined in v1.5.1–v1.5.2)*

- `[x]` **Interactive D3 Charts, Crosshair, Load/Temps & CSV Export** *(v1.5.0 · v1.5.1)*
  - **Target layers:** `collector-core`, `web-dashboard`
  - **Scope:** Direct D3 hover crosshair, flipping tooltip, and `avg · peak` readout without Vue reactivity overhead, `Space` pause/resume, `Load` / `Temps` mode toggle, 5th live GPU chart, keyboard shortcuts (`L`, `T`, `I`, `Space`, `1`–`4`), and RFC 4180 CSV export of buffered history.
- `[x]` **Maintenance Alert Snooze & Expanded Zero-Syscall Alert Rules** *(v1.5.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** 15-minute to 24-hour alert mute/snooze from the tray menu, Settings, and `/control/alerts/snooze`, Windows `WM_POWERBROADCAST` 15-second wake-from-sleep spike suppression, and sustained swap, low-battery, Linux PSI, network error-burst, slow-probe, and fast-filling-disk rules.
- `[x]` **Click-Through HUD Strip, Custom Readouts & Linux Parity** *(v1.5.0 · v1.5.2)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Mouse pass-through (`WS_EX_LAYERED | WS_EX_TRANSPARENT`) on the 36 px HUD strip with subtle 88% translucency cue, customisable Temps / Network / Disk I/O segment toggles with automatic strip sizing (`v1.5.2`), disk saturation/await/queue metrics, GPU power/fan RPM, SMBIOS memory speed/slots, grouped process instance counts, Linux cgroup v2 memory caps, unauthenticated `GET /healthz`, and `systemd` `sd_notify` readiness/watchdog support.

---

## 5. Compact Alerts, Threshold Parity & Live Freeze *(Shipped in v1.6.0)*

- `[x]` **Active Alerts Banner, Incident Drawer & Quick Snooze** *(v1.6.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Wired `Feed.alerts` directly into the native compact window via `AlertEngine::subscribe_revision()`: a slim severity-tinted warning/critical/muted banner with one-click **Mute 30m / 2h / Resume** controls, an expandable incident drawer (up to 6 incidents, active first, showing peak vs threshold, elapsed duration, and top-3 onset culprit processes), and Windows alert-balloon click handoff (`NIN_BALLOONUSERCLICK`) that leaves HUD mode if active and scrolls to top.
- `[x]` **Live / Pause Freeze Toggle in Compact Title Bar** *(v1.6.0)*
  - **Target layers:** `native-desktop`
  - **Scope:** Exposed `CompactWindow.live` directly in the compact title bar as a clickable Live / Paused pill (green bolt live, amber `PAUSED` pill at ≥ 390 px, compact pause icon below 390 px), paired with `Space` in compact card view, immediate `PAUSED_TIMER` reset on pause, and bidirectional sync with Settings' *Live readings* toggle.
- `[x]` **Configured `temp_thresholds` Across Snapshot, Compact & HUD** *(v1.6.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Stamped `temp_thresholds` on `Snapshot` (`HttpSystemView` and `WsSystemView`, matching `usage_thresholds`) and replaced hardcoded 50/70 °C and 45/60 °C colour bands across Compact, HUD, and Vue web views (including Temps-mode live charts) with inclusive `>=` checks against user-configured thresholds from `settings.json`.

---

## 6. Everyday Compact Ergonomics & Context Controls *(Shipped in v1.7.0)*

- `[x]` **Hover Tooltips & Native Right-Click Context Menus** *(v1.7.0)*
  - **Target layers:** `native-desktop`
  - **Scope:** Added pure reactive, pixel-snapped hover tooltips for every icon-only control in `TitleBar` and `HudBar` (plus an amber paused dot and border cue in `HudBar`), and a native Win32 `TrackPopupMenu` right-click/keyboard (`Shift+F10` / `VK_APPS`) context menu for Pin, HUD mode, Click-through HUD, HUD segment toggles, Pause/Live, Recheck services, Dark theme, Copy diagnostics, Full dashboard, Open in browser, Settings, and Hide to tray.
- `[x]` **Keyboard Shortcuts, Keyboard Scrolling & Draggable Scrollbar** *(v1.7.0)*
  - **Target layers:** `native-desktop`
  - **Scope:** Added platform-neutral keyboard shortcut and scroll-key mapping (`src/compact/shortcuts.rs`) for `Esc`, `Space`, `P`, `H`, `T`, `F`, `Ctrl+,`, `Ctrl+Shift+C`, `R`, `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`, paired with an interactive draggable and track-clickable scrollbar thumb in the 8 px right page margin with automatic clamping on layout changes.
- `[x]` **Persisted Process Sort & Safe Row Drill-Down Actions** *(v1.7.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Persisted Top Processes sort order (`process_sort`) in `window.json`, added in-place process row updates with expandable PID, username, grouped `member_pids`, and inline **Copy / Locate / Task Mgr** pills, plus a strictly read-only Win32 row right-click menu (*Copy name*, *Copy PID*, *Copy name & PID*, *Open file location* via Shell PIDLs, and *Open Task Manager*).
- `[x]` **Compact Server Status Indicator & One-Click Diagnostics Copy** *(v1.7.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added a quiet serving / stopped / error status dot beside the Vigil mark in `TitleBar` showing the listen address and live connected WebSocket count on hover (clicking opens the browser when serving or Settings otherwise), plus one-click privacy-safe Markdown diagnostics copy (`Ctrl+Shift+C` or context menu) with auto-clearing transient toast pills.

---

## 7. Floating HUD Strip & Overlay Polish *(Shipped in v1.8.0)*

- `[x]` **Hide HUD from Taskbar & `Alt+Tab` (`WS_EX_TOOLWINDOW`)** *(v1.8.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added opt-in *"Hide from taskbar & Alt+Tab"* (`hud_hide_taskbar`) persisted in `window.json`, applying `WS_EX_TOOLWINDOW` (and clearing `WS_EX_APPWINDOW`) strictly in HUD mode with a single hidden swap on mode changes so a pinned HUD strip stays off the taskbar and `Alt+Tab` while remaining visible across Windows 10/11 virtual desktops.
- `[x]` **Configurable HUD Opacity & Quick Click-Through Override** *(v1.8.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Replaced fixed 88% translucency with a continuous `60%–100%` HUD opacity slider in Settings (live-previewed on drag) and preset menu (`hud_opacity`), optional hover-to-brighten (`hud_hover_brighten`) across both `HTCAPTION` and `HTCLIENT`, a zero-hook momentary `Ctrl+Shift` hover override (latching through drags, capture and popup menus), and a dedicated global hotkey (`click_through_hotkey`) to toggle click-through from any app.
- `[x]` **Magnetic Monitor-Edge & Corner Snapping** *(v1.8.0)*
  - **Target layers:** `native-desktop`
  - **Scope:** Added pure cross-platform snapping geometry (`src/native/snap.rs`) wired into `WM_MOVING` in `frame.rs` using `DWMWA_EXTENDED_FRAME_BOUNDS` visible insets so both the HUD strip and compact window gently snap flush to any monitor's work-area edges, corners, and top/bottom horizontal centre during drag (bypassed when holding `Shift` alone), paired with six quick *Snap to* (`Top-Left` through `Bottom-Right`) actions in the HUD context menu.
- `[x]` **Expanded HUD Segments & Peripheral Micro-Bars** *(v1.8.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added optional **GPU VRAM** (`hud_show_vram`) and **Battery %** with charging bolt glyph (`hud_show_battery`), an auto-hiding clickable **Alert / Degraded Service dot** fed live by `AlertEngine` and `ProbeRunner::subscribe_revision()` (`WM_PROBES_REV`), and subtle 2 px coloured utilisation underline bars (`HudMetric`) beneath CPU, GPU, and RAM at zero extra horizontal width.

---

## 8. Deep Telemetry Parity & Interactive Sparklines *(Shipped in v1.9.0)*

- `[x]` **Multi-GPU Switcher & Expandable Adapter Drawer** *(v1.9.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Surfaced all readable adapters in `Snapshot.gpus` inside the compact GPU card via an inline `#N` active-adapter tag and expandable adapter drawer (persisted via `gpu_index` and `gpu_adapters_open` in `window.json`) showing per-adapter usage, VRAM, temperature, power draw, fan RPM, and meter, backed by internal `#[serde(skip)]` secondary-GPU rings in `HistoryStore` so clicking any adapter switches the headline GPU card, HUD GPU/VRAM readout, and GPU sparkline immediately.
- `[x]` **Service Checks: TLS Expiry Badges, Uptime % & Manual Recheck** *(v1.9.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added HTTPS leaf certificate expiry warning pills (`TLS Nd` warning ≤ 14 d, critical ≤ 3 d, or `TLS expired`, auto-surfacing expiring rows even when collapsed) and rolling `uptime_percent` badges (`>= 99%` normal, `< 99%` amber, `< 90%` red) to compact Services rows, plus a manual **Recheck** button in the Services header (`Host.recheck-services`, icon-only below 384 px and disabled while checking) that invalidates the probe cache and runs a fresh sweep immediately.
- `[x]` **Expandable Disk I/O, Memory Slots & CPU Sensor Source Details** *(v1.9.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Made Disk cards expandable on click (persisted via `disks_open` in `window.json`) to show split Read/Write throughput, IOPS, `avg_await_ms`, `queue_depth`, and uppercase filesystem badge; surfaced SMBIOS DIMM slot occupancy (`slots_used`/`slots_total`) and 80%/95% threshold-banded active swap utilisation on Memory; and displayed the active `cpu.temp_source` inside the expanded CPU drawer.
- `[x]` **Interactive Sparklines (`1m` / `5m` / `15m`, Temps Mode & Hover Readouts)** *(v1.9.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Upgraded compact sparklines to hydrate from the full 900-sample (15 m) `HistoryStore` with a slim `TrendBar` (`1m` / `5m` / `15m` spans via `spark_span` or keys `1`–`3`, conditional `Load` / `Temps` toggle via `spark_temps` or key `M` with per-card graceful fallback, and a `Sparklines ▸` chrome context submenu), min/max bucket decimation, native-DPI composited bitmap rendering (`Charts.render`), and undecimated hover inspection (`Charts.cursor` + `Charts.inspect`) showing a 1 px crosshair, curve dot(s), and pixel-snapped floating `avg · peak` readout pill.

---

## 9. Personalisation, Tray Flyout & System Theme *(Shipped in v1.10.0)*

- `[x]` **Customisable Card Visibility & Auto-Fit Window Height** *(v1.10.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added per-card compact visibility toggles (`Platform`, `CPU`, `GPU`, `Memory`, `Disks`, `Network`, `Battery`, `Services`, `Processes`, persisted via `hide_*` in `window.json`), secondary-drive grouping into an expandable **OTHER DRIVES** summary card (`collapse_secondary_disks` / `secondary_disks_open`), dormant process-scan throttling when Top Processes is hidden, an all-cards-hidden recovery banner, and optional **Auto-fit window height** (`auto_fit_height`) wired through Settings and the compact `Cards ▸` context menu.
- `[x]` **Single-Click Tray Toggle & Anchored Flyout Mode** *(v1.10.0)*
  - **Target layers:** `collector-core`, `native-desktop`
  - **Scope:** Added an opt-in single-left-click tray toggle (`tray_single_click` in `window.json`, handling `NIN_SELECT` / `NIN_KEYSELECT` with reopen-race suppression against blur-dismissed flyouts) alongside double-click, plus an **Anchored tray flyout** mode (`tray_flyout` and default-on **Dismiss on focus loss** stored as `flyout_keep_open`) that detects bottom/top/left/right/auto-hide taskbars and anchors the compact window neatly beside the notification area via `Shell_NotifyIconGetRect` (growing upward on bottom taskbars with `auto_fit_height`, preserving floating `place`, and staying open when pinned or hosting popup menus).
- `[x]` **Follow Windows System Theme (Auto Light / Dark)** *(v1.10.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Added `ThemeMode` (`Dark`, `Light`, `Auto`, persisted backwards-compatibly in `window.json` via `theme` alongside legacy `light`) that reads Windows' `AppsUseLightTheme` registry preference (`desktop::system_prefers_dark`) and listens live to `WM_SETTINGCHANGE` (`ImmersiveColorSet`) on `VigilCollectorTray`, keeping Compact (title-bar cycling button, `T` shortcut, and `Theme ▸` menu), Settings (3-way `Dark | Light | Auto` picker), WebView2 (`theme:dark` / `theme:light` / `theme:auto` IPC and `{ mode, active }` `vigil:theme` events), and standalone browser `matchMedia` Auto mode in lockstep.

---

## 10. Codebase Hygiene & Verification Hardening *(Shipped in v1.10.1)*

- `[x]` **Dead-Code Sweep & Dashboard Documentation Sync** *(v1.10.1)*
  - **Target layers:** `web-dashboard`
  - **Scope:** Removed unused `web/src/interfaces/ColorMap.ts`, legacy helpers/types/actions (`mapTextContrast`, `mapSpeedtestColor`, `SystemMetrics`/`SystemMetric`/`SystemMetricTrack`, `useSystemStore::setConnectionType`, `useThemeStore::getActiveTheme`, unused `HttpMaker` verb methods, dead `BarChart`/`PieChart`/`DataTable` props and vertical/nested modes, duplicate `formatAdapterRate`), unused `@fortawesome/free-regular-svg-icons` dependency, 34 unused Font Awesome icon imports, dead SCSS/duplicate dark-theme rules, and stale legacy references/`## Leftovers` in `docs/the-dashboard.md`; added `color-map` and bidirectional `icons` registry unit tests.
- `[x]` **Backend Unit-Test Coverage Gaps** *(v1.10.1)*
  - **Target layers:** `collector-core`
  - **Scope:** Added unit tests covering WebSocket upgrades, capacity caps (preserving worker IDs on `503`), `POST /worker` end-to-end handshake, live `WsSystemView` push/interval updates, client/abrupt close, `1001` shutdown close, and `1008` auth-epoch close (`src/server/ws.rs`); single-use worker ID generation, claiming, and expiry (`src/server/worker.rs`); `control::guard` exercised end-to-end as axum middleware on `private_router` (`src/server/control.rs`); and direct `collect_top`, `collect_top_cpu`, `collect_top_gpu`, `detect_pss`, `smaps_rollup` PSS parsing, ascending PSS detection, and streaming PSS top-N bound coverage (`src/metrics/process.rs`).
- `[x]` **Playwright E2E Smoke Suite in CI** *(v1.10.1)*
  - **Target layers:** `web-dashboard`
  - **Scope:** Wired `npm run test:e2e` (`web/e2e/dashboard.spec.ts`) into `.github/workflows/ci.yml`'s `dashboard` job with OS/arch/version-keyed `chromium-headless-shell` caching, failure-only trace artifact upload, interactive live ↔ static navbar toggle coverage, compact-window `pageerror` checks, and deterministic disconnect reconnects; synced `README.md`, `web/README.md`, `docs/the-dashboard.md`, `docs/ARCHITECTURE.md`, and `AGENTS.md`.

---

## 11. Flexible Alerting, Probes & Turnkey Defaults *(Shipped in v1.11.0)*

- `[x]` **Turnkey First-Run Polish with Empty Default Probes** *(v1.11.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Replaced the personal default probe targets (`edcs.app` and `api.edcs.app`) in `src/config.rs` with an empty default probe list (`[]`) for fresh installations while preserving any existing probes in `settings.json`, and updated Compact, Settings, and the web dashboard (`ServiceStatus` / `CompactServices`) with clean, helpful empty states and zero idle probe polling when none are configured.
- `[x]` **Per-Rule Alert Toggles & Webhook Authorisation Header** *(v1.11.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Added optional per-rule alert enable/disable toggles in `AlertSettings` (`alerts.rules` across `src/config.rs`, `src/alerts.rs`, native Settings, and web Settings) so any of the 15 alert rules (CPU/GPU/RAM/disk utilisation, temperatures, swap pressure, low battery, Linux PSI, network error bursts, fast-filling disks, slow probes, service outages, and TLS expiry) can be disabled without muting all alerts, plus an optional custom `Authorization` header (`alerts.webhook_authorization`, e.g. Bearer token for private `ntfy` or authenticated webhook endpoints) redacted from `Debug`, logs, and diagnostics exports.
- `[x]` **Configurable Expected HTTP Status Codes on Service Probes** *(v1.11.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Allowed each HTTP/HTTPS probe in `settings.json` and Settings to specify optional expected status codes, comma-separated lists, inclusive ranges, or `1xx`–`5xx` status classes via `expected_status` (defaulting to standard `2xx`/`3xx` when unset, backwards-compatible with existing configs), validated in `Settings::validate` and Settings forms, evaluated in `ProbeRunner` (`src/server/probes.rs`, accepting `HEAD` `405` directly when expected), and surfaced clearly on mismatch across Compact, the web dashboard, Alerts, and Diagnostics.

---

## 12. Cross-Platform Telemetry Parity & Temperature Units *(Shipped in v1.12.0)*

- `[x]` **Linux Intel GPU & Per-Process GPU Telemetry** *(v1.12.0)*
  - **Target layers:** `collector-core`
  - **Scope:** Extended Linux GPU collection (`src/metrics/gpu_linux.rs`, `src/metrics/gpu_nvidia_linux.rs`) to read Intel GPUs (`i915` RC6 and `xe` `gtidle` idle-residency utilisation, `lmem` / `tile*` VRAM, and `hwmon` temperature, power/`energy1_input`, and fan RPM while respecting runtime-PM suspend status) alongside AMD and NVIDIA, and added Linux per-process GPU utilisation via DRM `fdinfo` (AMD/Intel) merged with NVML `nvmlDeviceGetProcessUtilization` (NVIDIA) to populate `processes_by_gpu` and `Process.gpu` on the slow scan cadence while preserving dormant scan throttling.
- `[x]` **macOS Disk I/O, Network Counters & Apple Silicon GPU Telemetry** *(v1.12.0)*
  - **Target layers:** `collector-core`
  - **Scope:** Closed the remaining macOS collector gaps without elevated privileges across `src/metrics/disk.rs`, `src/metrics/net.rs`, and `src/metrics/gpu_macos.rs`: unprivileged `IOKit` `IOBlockStorageDriver` disk throughput, IOPS, and `avg_await_ms` (resolving APFS containers to their backing physical drives via `statfs(2)`), `sysctl` `NET_RT_IFLIST2` 64-bit active link speed and input/output drop counters, and `IOAccelerator` GPU utilisation and VRAM (`AGXAccelerator` unified memory on Apple Silicon, AMD/Intel on Intel Macs) with optional dynamic `libIOReport` power/residency and `IOHID` GPU die temperature.
- `[x]` **Display Temperature Unit Toggle (`°C` / `°F`)** *(v1.12.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Added a persisted display temperature unit preference (`TempUnit` / `temp_unit` in `window.json`, `tempUnit` Pinia store in `localStorage`, defaulting to `°C`) synced live without echo loops across the native compact monitor (cards, drawers, 36 px HUD strip with automatic width resizing for three-digit `°F`, and Temps-mode sparklines), Settings, tray hover tooltip, and the web dashboard (navbar `°C`/`°F` selector, stat cards, Disk List, compact view, and nullable/clamped Temps-mode live charts), while keeping wire JSON, Prometheus `GET /metrics`, alerts, diagnostics, CSV exports, and `settings.json` thresholds canonical in `°C`.

---

## 13. Multi-Platform Releases & Package Managers *(Shipped in v1.13.0 · Feature-Complete)*

- `[x]` **Linux & macOS Release Binaries** *(v1.13.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Extended `.github/workflows/release.yml` into a 3-job multi-platform pipeline (`prepare` building `web/dist` once, 5-target native `build` matrix across `windows-latest`, `ubuntu-24.04`, `ubuntu-24.04-arm`, `macos-15`, and `macos-15-intel` smoke-tested via `.github/scripts/smoke_test.py`, and `publish`) publishing reproducible Linux (`x86_64`, `aarch64`) and macOS (`arm64`, `x86_64`) `.tar.gz` archives alongside Windows `vigil.exe` with unified `SHA256SUMS.txt` verification, keeping the Windows self-updater's `vigil.exe` asset matching and PE/SHA-256 verification (`src/updater.rs`) intact.
- `[x]` **Package Manager Distribution (WinGet, Scoop, Homebrew & `.deb`)** *(v1.13.0)*
  - **Target layers:** `collector-core`, `native-desktop`, `web-dashboard`
  - **Scope:** Added MIT `LICENSE`, reproducible templates under `packaging/`, `.github/scripts/package_release.py` (with `test_package_release.py` in CI), and release automation generating `xz`-compressed Linux `.deb` packages (`amd64` and `arm64`, adapting `systemd/vigil.service` to `/usr/lib/systemd/system/vigil.service` with `User=vigil`, `Type=notify`, `WatchdogSec=30s`, `/etc/default/vigil`, and dynamic `readelf -V` `libc6` dependencies, verified live via `dpkg -i` / `dpkg --purge`), Scoop (`vigil.json`), Homebrew (`vigil.rb`, syntax-checked via `ruby -c`), and WinGet schema `1.9.0` (`vigil-v<version>-winget.zip`) manifests, plus full installation, upgrade, and checksum verification instructions in `README.md`.
