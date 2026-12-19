# Cross-Surface Parity Matrix & Design Tokens

Reference details for the `vigil-ui-parity-branding` skill.

## 1. Shared Colour Tokens (`web/BRANDING.md` ↔ `dark.scss` ↔ `ui/common.slint`)

| Role | Canonical Dark (`BRANDING.md`) | Web (`dark.scss` dark) | Slint (`common.slint` dark) | Notes |
|---|---|---|---|---|
| Canvas / Page | `#101014` | `--bg-page: #101014` | `Theme.page: #101014` | Also `window.rs::DARK_CANVAS` (light `#f2f2f4`) |
| Surface | `#18181E` | `--bg-surface: #18181e` | `Theme.surface: #18181e` | Panels & always-dark caption bars |
| Elevated | `#202027` | `--bg-elevated: #202027` | `Theme.elevated: #202027` | Inputs, tracks, secondary controls |
| Hover | `#25252E` | `--bg-hover: #25252e` | `Theme.hover: #25252e` | Interactive surfaces |
| Border | `#2C2C35` | `--border-default: #2c2c35` | `Theme.border: #2c2c35` | Fine dividers & outlines |
| Primary text | `#E4E4E7` | `--text-primary: #e4e4e7` | `Theme.text: #e4e4e7` | Headings, values, body |
| Secondary text | `#A1A1AA` | `--text-secondary: #a1a1aa` | `Theme.muted: #a1a1aa` | Labels, supporting copy |
| Muted / Dim text | `#71717A` (spec) | `--text-muted: #a1a1aa`, `--text-dim: #92929d` | `Theme.dim: #a1a1aa` | Brightened for dark-mode readability; keep spec & code aligned |
| Primary Violet | `#8B5CF6` | `--accent: #8b5cf6` | `Theme.primary: #8b5cf6` | Primary actions, active toggles, selected tab indicator |
| Violet highlight | `#A78BFA` | `--accent-highlight: #a78bfa` | `Theme.accent: #a78bfa` | Chart strokes, sparklines, focus emphasis |
| Violet selection | `#282037` | `--accent-muted: #282037` | `Theme.accent-muted: #282037` | Selected controls only |
| Healthy | `#34D399` | `--status-ok: #34d399` | `Theme.ok: #34d399` | LIVE, online, cool temp |
| Warning | `#EAB54F` | `--status-warn: #eab54f` | `Theme.warn: #eab54f` | Warning band, slow services, warm temp |
| Critical | `#F87171` | `--status-crit: #f87171` | `Theme.crit: #f87171` | Critical band, offline, hot temp |
| Information | `#60A5FA` | `--status-info: #60a5fa` | *(not yet in Slint)* | Informational badges/feedback |

Watch light-mode parity when editing tokens: ensure light canvas (`#f2f2f4`),
surfaces, borders, warning amber, and primary-button contrast stay harmonious
and accessible (WCAG AA >= 4.5:1) on both surfaces.

## 2. Shared Metric Formatting & Compact Behaviour

| Feature | Exact Shared Rule |
|---|---|
| `gpuModel(name)` | Trim and strip leading `NVIDIA `, `AMD `, or `Intel ` (fallback to full trimmed name if empty). |
| `memoryName(mem)` | Join non-empty `type` and `manufacturer` with `" · "`. |
| `shownDisks(disks)` | Keep `total.isFinite() && total > 0`, drop `/dev/loop*`, deduplicate by `device` (first mount wins). If empty, render one unnamed card from primary `disk` + `disk_io`. |
| `diskName(disk)` | Trim trailing `\`, append `" · <label>"` when `label` is non-empty. |
| `diskThroughput` | Use `disk.io` (`read + write`) if present; fall back to machine `disk_io` **only** when exactly 1 disk is shown; otherwise omit rate & sparkline. |
| Sizes (`format-size.ts` / `Usage::of`) | Binary 1024 scaling (`MiB` / `GiB` / `TiB`), 2 decimals (`process` memory uses whole `MiB` below 1 GiB, 2 decimals from `GiB` upward). |
| Rates (`format-rate.ts` / `rate`) | Binary 1024 thresholds (`B/s` integer, `KB/s` 1 dp, `MB/s` & `GB/s` 2 dp); non-finite/negative → `0 B/s`. |
| Sparklines | 60 slots (`HISTORY = 60`), Steffen `curveMonotoneX`, `1.15×` headroom above tallest reading, floors: CPU/GPU `25%`, Memory fixed `0–100%`, Disk `1 MiB/s`, Network `64 KiB/s` (shared scale across TX and RX). |
| Processes | Top 5 collapsed (`View all` expands to 10). CPU shown divided by `cores.max(1)` (share of whole machine). Bars scaled to busiest row clamped to `[2%, 100%]` with min `most` (`1.0` CPU/GPU, `0.001` mem). GPU column visible when any row has numeric `gpu`; GPU sort interactive only when `processes_by_gpu` is non-empty. |
| Service checks | Poll every `30s`; Offline if `!ok`, Slow if `latency_ms >= 800`, else Online. Summary: `Checking` / `All Down` / `N Down` / `Degraded` / `All Operational`. Collapsed compact view shows only Slow & Offline rows. |

## 3. Shared Settings Rules (`SettingsView.vue` ↔ `src/settings/form.rs` ↔ `src/config.rs`)

- **Payload keys**: `address`, `port_number`, `max_ws_connections`,
  `ws_push_interval`, `logging_enabled`, `log_level`, `probes`,
  `probe_timeout`, `usage_thresholds`. Send only modified keys in `PUT` /
  `Panel::change`.
- **Ranges**: port `1..=65535`, connections `0..=10_000`, interval
  `0.1..=3600.0` s, probe timeout `0.1..=120.0` s, probes `<= 50`, non-empty
  names, URLs starting `http://` or `https://` (case-insensitive).
- **Log levels**: accept `DEBUG`, `INFO`, `WARNING`, `WARN`, `ERROR` (any
  case); normalise `"WARN"` → `"WARNING"` for UI display so the selector is
  never blank. Keep at most 2,000 log lines in memory; auto-pause `Follow` when
  scrolling up and resume at the bottom.
- **Feedback notes**: success notes clear after `4 s`; errors stay visible.
  Untouched Server forms track external status changes (e.g. tray Restart).

## 4. British Spelling Quick Reference

| Use (British) | Avoid (US) |
|---|---|
| `colour`, `coloured` | `color`, `colored` (except CSS/API identifiers) |
| `utilisation` | `utilization` |
| `behaviour` | `behavior` |
| `minimised`, `maximised`, `minimise`, `maximise` | `minimized`, `maximized`, `minimize`, `maximize` (except Win32/IPC identifiers) |
| `serialise`, `serialised`, `normalise`, `initialise` | `serialize`, `normalize`, `initialize` |
| `centre`, `centred` | `center`, `centered` |
| `cancelled` | `canceled` |
| `licence` (noun) | `license` (noun) |
