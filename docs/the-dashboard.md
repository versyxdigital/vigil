# The dashboard

The web dashboard is the Vue 3 + TypeScript app in [web/](../web/). Vite
builds it into `web/dist`, the collector embeds that in its binary and
serves it at `/` from its public server, and from the private listener
behind the full dashboard's window where there is one. Any other GET the
API doesn't handle gets the page too, so its own routes survive a reload.

It runs in three places:

- **Any browser**, on the same machine or across the network, from the
  public server (`address:port`, 4500 by default). It always gets the
  full layout, at any width.
- **The full dashboard's window** on Windows: a WebView2 control loading
  the same page from the tray process's private listener on `127.0.0.1`.
  There the navbar is the window's title bar, the gear opens the native
  Settings window, and below 900 CSS px the page switches to its compact
  layout. This is the only place the compact layout appears.
- **`npm run dev`** on port 8888, with the API forwarded to a running
  collector (see [Development workflow](#development-workflow)).

For the structural map, see [ARCHITECTURE.md](./ARCHITECTURE.md). For
end-to-end lifecycle, see [how-it-flows.md](./how-it-flows.md). For where
the payload's numbers come from, see [the-sampler.md](./the-sampler.md).
For a quick start, see [web/README.md](../web/README.md).

## Source map

```
web/src
├── main.ts            boot: Pinia (+ persisted state, store.http), router, icons, Bootstrap, styles
├── config.ts          origin-relative URLs, VITE_* values, service-check timings
├── version.ts         fallback version for the footer (tracked; rewritten by `npm run build`)
├── App.vue            shell: navbar, loading overlay, optional AuthGate, page, footer; window classes; theme, temp-unit and page events
├── router/index.ts    `/`, `/settings`, everything else → `/`
├── views/             DashboardView (full and compact), SettingsView
├── stores/            system, theme, tempUnit, control, auth, loading
├── composables/       useWindowFrame, useCompactLayout, useProbes, useEvents, useDocumentTitle
├── components/        SiteNavbar (with diagnostics export, °C/°F & theme toggles, Sign Out), SiteFooter, SiteLogo,
│   │                  PageHeader, PageLoading, AuthGate, SectionHeader, ServiceStatus,
│   │                  IncidentTimeline, DataTable
│   ├── stats/         StatCard, PlatformDetail, CpuDetail, GpuDetail, UsageDetail, DiskList
│   ├── charts/        GaugeChart, RealtimeLineChart, NetworkTrafficChart, DiskIoChart,
│   │                  BarChart, PieChart
│   └── compact/       CompactDashboard, CompactCard, SparkLine, CompactProcesses, CompactServices
├── utilities/         frame-loop, chart-window, csv-export, diagnostics, probe-status,
│                      hardware, format-size, format-rate, temperature, usage, color-map, icons, resize-observer
├── plugins/           http.ts (native fetch GET wrapper the system store uses)
├── interfaces/        payload and control API types
└── assets/            main.scss (light base, window rules), dark.scss, _variables.scss
```

## Boot

[main.ts](../web/src/main.ts) creates Pinia with
`pinia-plugin-persistedstate` and a small plugin that puts `http`, the
native `fetch` wrapper from [plugins/http.ts](../web/src/plugins/http.ts)
(base URL = the page's origin), on every store as `this.http`. It installs the
router, registers `<font-awesome-icon>` over the icon library in
[icons.ts](../web/src/utilities/icons.ts), and imports Bootstrap's script
and `main.scss`. [index.html](../web/index.html) has
`<body data-theme="dark">`, so the first paint is dark.

[App.vue](../web/src/App.vue) runs `theme.load()` and `tempUnit.load()`, adds `html.vigil-window`
in the full dashboard's window (`framed`, see [Native IPC](#native-ipc))
before anything is drawn, and toggles `html.vigil-compact` from
`useCompactLayout`. In the window the bar stays put and `.app-body`
scrolls beneath it, taking keyboard focus on mount so Page Down works
without a click. On mount App.vue listens for `vigil:theme`, `vigil:temp-unit`, `pagehide`
and `pageshow` (see [The data path](#the-data-path)) and calls
`useControlStore().detect()`. It renders `SiteNavbar`, `PageLoading` (on
the dashboard route only), the routed view and `SiteFooter`, and scrolls
`.app-body` to the top on a route change.

## Configuration and build-time env

Everything in [config.ts](../web/src/config.ts) is fixed when the bundle
is built. Every URL is built from `window.location.origin`, so the page
talks to whichever listener served it and has no API URL settings.

| Value | Source | Default | Used for |
|---|---|---|---|
| `app.name` | `VITE_APP_NAME` | `Vigil` | Navbar eyebrow, the footer's "Powered by" link, the tab title suffix (`Host Overview \| Vigil`) |
| `app.title` | `VITE_APP_TITLE` | `System Monitor` | Navbar title |
| `app.version` | `VITE_APP_VERSION` (set by `build.rs` to the crate version), else `APP_VERSION` in `version.ts` | `1.11.0` | Footer pill `v…` |
| `app.deployment` | `VITE_DEPLOY_REGION`, `VITE_DEPLOY_INSTANCE` | empty | One navbar chip `REGION · INSTANCE` (upper-cased, hidden in the compact layout), and a footer pill each |
| `api.connectionType` | `VITE_CONNECTION_TYPE` | `websocket` | The mode of a browser's first visit to that origin only (see [Stores](#stores)) |
| `api.urls` | origin | — | `http`, `worker` (`/worker`), `websocket` (`ws(s)://…/connect`) |
| `services.pollInterval` | — | `30_000` ms | `/probes` polling and static-mode `/system` polling |
| `services.thresholds.slow` | — | `800` ms | A service check at or above this is Slow |

In the full dashboard's window the navbar's brand is the logo alone
(`PageHeader` is left out), so neither name nor title appears there.
Under `npm run dev` the footer shows `1.11.0` unless `VITE_APP_VERSION` is
set.

## Routing

[router/index.ts](../web/src/router/index.ts), with web history based at
`import.meta.env.BASE_URL`:

| Path | Name | Does |
|---|---|---|
| `/` | `dashboard` | `DashboardView` |
| `/settings` | `settings` | `SettingsView`, loaded on demand; `beforeEnter` lets it through only if `control.detect()` is true, else redirects to `/` |
| anything else | — | redirects to `/` |

The loading overlay renders only on `/`. The status chip and the live
switch are hidden on `/settings`. `useDocumentTitle` sets the tab
title (`Host Overview | Vigil`, `Settings | Vigil`).

## Stores

| Store | Holds | Persisted (`localStorage` key) |
|---|---|---|
| `system` ([system.ts](../web/src/stores/system.ts)) | `data` (the last `/system`), `realtime` (the last WebSocket frame), `history`, `longHistory` (non-reactive via `markRaw`), `historySeeded`, `historyHydrated`, `connection`, `connectionType`, `live`, `failed`, `running`, `poll`, `retry` and `retryDelay` (the back-off), `overdue` and `frameGaps` (the watchdog), `attempt`; the getter `status` for the chip | `system`: `{connectionType}` |
| `theme` ([theme.ts](../web/src/stores/theme.ts)) | `theme`, `active` | `theme`: `{theme, active}` |
| `tempUnit` ([tempUnit.ts](../web/src/stores/tempUnit.ts)) | `unit` (`"c"` \| `"f"`, defaulting to `"c"`) | `tempUnit`: `{unit}` |
| `control` ([control.ts](../web/src/stores/control.ts)) | `available`, `status`, `settings`, `update`, `logs`, `newestLog` | nothing |
| `auth` ([auth.ts](../web/src/stores/auth.ts)) | `required`, `authenticated`, `checked`, `busy`, `error`, and `locked` getter for optional `api_token` sessions (`GET /auth/status`, `POST /auth`, `DELETE /auth`) | nothing (`HttpOnly` cookie `vigil_auth`) |
| `loading` ([loading.ts](../web/src/stores/loading.ts)) | `loaded`, `error`, `message` for the overlay; `toggle()` clears `error` | nothing |

Persistence is per origin (scheme, host and port). `connect()` sets
`connectionType` whenever it starts a mode, so it is saved on a
browser's first visit and from then on wins over `VITE_CONNECTION_TYPE`:
a rebuild with a different default changes nothing for a browser that
has been before. In the full dashboard's window, `localStorage` lives in
the WebView2 profile (`%LOCALAPPDATA%\Vigil\WebView2`), which is keyed by
origin; that is why the private listener's port is remembered in
`window.json`. The window also holds the `HttpOnly` session cookie
`vigil_session` (set by `/control/session`) and the sessionStorage flags
`vigil:themed` and `vigil:temp-unit-seeded`.

## The data path

Most views read `system.live ? system.realtime : system.data`. The
WebSocket frame has no `platform` or `user` and carries `uptime` at the
top level (see [the-sampler.md](./the-sampler.md)), so the platform name,
kernel and logo always come from `data`. The page uses `/system`, `/history`, `/events`, `/worker`, `/connect`,
`/probes`, `/auth/status` and `/auth`, plus `/control/status` on load and the
rest of `/control` (including `POST /control/alerts/test`) on the Settings
page. It never asks for `/network`. In a browser (non-framed),
`DashboardView`'s `onBeforeMount` checks `auth.checkStatus()` first so a
locked public server presents `AuthGate` cleanly (with `:inert` on the
navbar and body and `<PageLoading>` suppressed) before firing protected API
requests. The navbar also offers one-click **Diagnostics** export (`Copy
Markdown` or `Download JSON`, sanitising any credentials, query strings or
fragments from probe URLs) and **Sign Out** (`DELETE /auth`) when public
authentication is active.

**Start.** `DashboardView`'s `onBeforeMount` calls `system.connect()`
with `websocket` true when `system.connectionType ??
config.api.connectionType` is `"websocket"`. `connect()` does nothing
when that mode is already running (coming back from `/settings`);
otherwise it calls `stop()`, sets `connectionType` and `running`, and
starts the mode. Every `/system` read goes through `this.http`; a good
answer goes into `data`, and one that fails gives `null` rather than
throwing.

**Live.** Each try (`tryLive`) GETs `/system`, then POSTs `/worker` with
`fetch` (the collector ignores the `{"connection":"monitor"}` body; the
id it returns expires after 5 s if unclaimed), then opens
`/connect?id=<id>`. A `POST /worker` that fails (a network error, or an
answer that isn't 2xx, isn't JSON or has no `id`) is logged to the
console and counts as a failed try. The collector sends a frame as soon
as the socket opens and then every `ws_push_interval` seconds (1 by
default, 0.1–3600 in Settings), and the page updates once per frame. A
frame that isn't a JSON object is logged and skipped. The first good frame on a
socket sets `live`, clears `failed` and puts the back-off back to 1 s.
Every good frame goes to `liveUpdate`, which `$patch`es `realtime`, then
explicitly resets optional fields (`gpu`, `gpus`, `processes`,
`processes_by_cpu`, `processes_by_gpu`, `disks`, `network_interfaces`,
`pressure`, `battery`, `cpu.per_core`, `temp_thresholds`) when omitted by `skip_serializing_if`
(`staticUpdate` does the same for `data`). Then `liveUpdate` appends to
`history` and `longHistory`.

**Static.** `startPollingApi` reads `/system` at once and then every
30 s (`config.services.pollInterval`, the `poll` interval), whether or
not a read succeeds. A failed read sets `failed`, which the chip shows as
OFFLINE; the next good one clears it. Static mode hides the live chart
row, and the sparklines stay empty if the page started static, or freeze
on the last live minute if it was switched from live.

**Switching.** The navbar's bolt/pause switch calls `system.toggle()`,
which runs `connect()` for the other mode. Its `stop()` ends the old
one: it clears the static timer and any pending retry, closes the
socket, drops the feed's `uptime` (so the Platform card shows
`/system`'s, which static mode reads again every 30 s) and bumps
`attempt`, so that an answer still on its way for the old mode is
dropped. It is the page's own switch, separate from the native compact window's
title-bar Live/Pause toggle and Vigil's Settings window switch.

**Leaving the page.** On `pagehide`, `App.vue` calls `system.stop()`, so
the store asks nothing more of the collector. On a `pageshow` from the
back/forward cache (`event.persisted`) it calls `connect()` again in the
saved mode, if a mode was running when the page was left.

### The history buffers

`history` holds the last `HISTORY_LENGTH` = 60 readings of each series,
oldest first: a minute at the default push interval, for the compact
layout's sparklines. `longHistory` (wrapped in `markRaw` so per-tick appends
trigger no Vue reactivity) holds up to `LONG_HISTORY_LENGTH` = 900
timestamped readings (15 minutes at 1 s) for hydrating and zooming the full
layout's live charts. A reading that isn't a finite number is stored as 0.
When the live socket opens (initially or after an outage), `hydrateHistory`
fetches `GET /history` once, shifts collector timestamps into browser
wall-clock time via `now_ms`, merges any fresher live frames that arrived
in flight, and increments `historySeeded` so open charts re-seed cleanly;
`liveUpdate` then appends each incoming frame.

| Series | From each frame |
|---|---|
| `cpu`, `mem` | `cpu.usage`, `mem.percent` |
| `gpu` | `gpu.usage`, or 0 without a card |
| `diskIo` | `disk_io.read_bytes_per_sec + write_bytes_per_sec` |
| `disks[mountpoint]` | `diskThroughput` of each `shownDisks` entry |
| `rx`, `tx` | `network.rx_bytes_per_sec`, `tx_bytes_per_sec` |

`disks` is rebuilt every frame, so a disk that leaves the list loses its
series and starts afresh if it returns. Both history buffers live in the
store so sparklines and line charts survive layout switches and window
resizes without losing data.

### When the socket closes or fails

A socket closes when its listener stops serving (the public server
stopped, restarted or moved from the tray or Settings, or Vigil quitting;
the collector sends `1001 Going Away` first), or when the network drops.
In the full dashboard's window the page is on the private listener, which
keeps running while the public server is stopped, restarted or moved, so
there only Vigil quitting ends it. A socket that can't open (a `503`
when the listener is at its connection cap, `max_ws_connections`, 20 by
default, on the public server and 8 on the private one; a `403` for a
refused worker id) closes too, so `onclose` handles both.

The page then tries again by itself. `retryLive()` sets `live` false,
drops the feed's `uptime`, sets `failed` (the chip says RECONNECTING) and
schedules the next `tryLive` after `retryDelay`: a fresh `/system`, a
fresh worker id and a new socket. The wait starts at `RETRY_FIRST_MS`
(1 s) and doubles after each failed try up to `RETRY_LONGEST_MS` (30 s):
1, 2, 4, 8, 16, 30, 30 … s. A `/system` read or `POST /worker` that
fails is a failed try too. Meanwhile the views show `data`, read again
on each try; the live chart row is hidden while reconnecting and re-seeds
from `GET /history` when frames come back, and the sparklines pause. A page left on an old address after
the public server moves to another port keeps trying that address, every
30 s once the wait is at its longest.

**The quiet-feed watchdog.** A machine that sleeps, is switched off or
loses its network can leave a socket open with nothing coming, and a
browser may not notice for minutes. So after each frame `watchFeed`
waits `QUIET_GAPS` (3) times the longest of the last 3 gaps between
frames (`frameGaps`), and never less than `QUIET_SHORTEST_MS` (10 s), for
the next one: 10 s at the default push interval. If none comes, the
store logs "websocket feed went quiet", closes the socket itself and
retries as above. A socket that opens but sends no frame within 10 s is
closed and retried too. Until a socket has sent two frames its own gaps
aren't known, so on its first frame it waits on the gaps an earlier
socket saw, and forgets them if that wait runs out; with none, it
doesn't wait at all. So after `ws_push_interval` is lengthened (from 1 s
to 60 s, say) an open page may show RECONNECTING once or twice, briefly,
while it learns the new rate.

### Connection status and the loading overlay

The navbar shows `system.status`, which tracks the current data feed.
The live switch shows the selected connection mode.

| `status` | Text | When | Colour |
|---|---|---|---|
| `live` | LIVE | Live mode, frames arriving | Green |
| `connecting` | CONNECTING | Live mode, before the first frame | Grey |
| `reconnecting` | RECONNECTING | Live mode, after a try failed or the feed was lost, until a frame arrives | Red |
| `static` | STATIC | Static mode | Amber |
| `offline` | OFFLINE | Static mode, the last `/system` read failed | Red |

Each state has its class (`status-live` …) and a tooltip. The static
ones give the 30 s interval. The indicator has `role="status"`. The
browser shows the label. The WebView2 title bar shows a steady dot and
exposes the state in the tooltip and visually hidden text.

[PageLoading.vue](../web/src/components/PageLoading.vue) is up only until
the dashboard first has data, and never comes back after that. The
navbar indicator shows later failures. `DashboardView` draws nothing
until then.
Its messages run "Connecting to system monitor...", "Opening websocket
connection...", "Websocket connected, loading dashboard...". In live mode
it goes with the first frame, in static mode with the first good
`/system` read. If `/system` was read but the feed then fails, it goes
as well, and the snapshot shows under RECONNECTING. If `/system` can't
be read first, it shows a warning triangle and "Unable to reach the
system monitor. Trying again...", which clears by itself once data
arrives (with the back-off in live mode, on the 30 s timer in static).
Its `z-index` is 1020, beneath the navbar (1030 in a browser, 1060 in
the full dashboard's window), so the theme and live switches work while
it is up, even after a failed first try.

## The full layout

[DashboardView.vue](../web/src/views/DashboardView.vue) renders, once the
overlay has gone, either `CompactDashboard` (in the compact layout) or
four sections. "Live" below means `realtime` when `system.live`, else
`data`.

| Section | Components | Payload fields |
|---|---|---|
| `#statistics` | `StatCard` + `PlatformDetail` | `data.platform.distro` (also picks `windows.png` or `linux.png`), `.kernel`; uptime from `realtime.uptime`, else `data.platform.uptime`; optional `POWER` row when `battery` is present; optional `PSI` row when Linux `pressure` contention > 0 |
| | `StatCard` + `CpuDetail` | live `cpu.usage`, `.name` (MODEL row only when present), `.freq` (MHz), `.temp` (n/a at 0, with active `temp_source` tooltip/label), `.cores` / `.physical_cores`, and an expandable per-core bar grid from `cpu.per_core[]` |
| | `StatCard` + `GpuDetail`, only when `gpu` is non-null | live selected card from `gpus[]` (falling back to `gpu`) with an inline `#0/#1` switcher when multiple GPUs exist: `.usage`, `.name` without its maker (`gpuModel`), `.mem.used`/`.total`, `.temp`, optional `.power_watts` and `.fan_rpm` |
| | `StatCard` + `UsageDetail` (Memory) | live `mem.percent`, `.free`, `.total`; TYPE row `data.mem.type · speed · slots · manufacturer` (`memoryName`); optional `SWAP` row when `swap_total > 0` |
| | `StatCard` + `UsageDetail` (Disk) | live `disk` (the primary partition only): `.percent`, `.free`, `.total` |
| `#status-row` | `ServiceStatus` | `/probes` (see [Service checks](#service-checks)) |
| | System Resources: `GaugeChart` × 3 or 4 | live `cpu.usage`, selected `gpu.usage` (with a card), `mem.percent`, `disk.percent` |
| `#d3-line-charts`, only while `system.live` | Toolbar: timeframe toggle (`30s`, `1m`, `5m`, `15m`), `Load` / `Temps` mode toggle, `Pause` / `Resume` (`Space`), and `Export CSV` (`csv-export.ts`) + `NetworkTrafficChart` (with expandable `Adapters` table from `network_interfaces[]`), `DiskIoChart` (with saturation/await/queue chips), `RealtimeLineChart` (CPU & Memory, plus 5th GPU live chart when a GPU is present) | Hydrated from `GET /history` into `longHistory` (up to 900 samples, including `cpuTemp`, `gpu`, `gpuTemp`, `memPercent`, `diskReadIops`, `diskWriteIops`), then appended on each live frame; hover crosshair + tooltip + `avg · peak` readout drawn directly in D3 without Vue reactivity |
| `#processes-and-storage` | Top Processes: `Memory` / `CPU` / `GPU` metric toggle + `BarChart` + `PieChart`, or `DataTable` | `processes`, `processes_by_cpu` and (when non-empty) `processes_by_gpu` (with grouped instance counts), from `realtime` when live and non-empty, else `data` |
| | Storage: `DiskList` | `disks[]` from `realtime` when live and non-empty, else `data`; every entry, unfiltered: `mountpoint`, `device`, `fstype`, optional drive `temp` (displayed in `°C` or `°F`), `used`, `total`, `percent` |

Without a card the stat cards are `col-lg-3`, four to a row; with one
they are `col-lg`, five to a row, and Platform takes a row of its own at
the `md` width where the others go two by two. The line charts are
`col-lg-3` each; the status row splits `col-lg-6`/`col-lg-6` and the
bottom row `col-lg-8`/`col-lg-4`.

Top Processes switches between Memory (`processes`, in MiB), CPU
(`processes_by_cpu`, shown in charts as a whole-machine share divided by
`cpu.cores`) and GPU (`processes_by_gpu`, shown only when the list is
non-empty, falling back to Memory if it disappears). The charts view merges
entries with the same name and charts them in muted violet and grey shades.
The table view (`DataTable`) has one column per key across the rows (`pid`,
`name`, `username`, `mem`, `cpu` as a share of one core, and `gpu` where
sent) and follows changes to the selected metric toggle while still letting
the user click any header to override sort column or direction. An empty
list draws a table with no rows.

When incidents exist in the collector's in-memory ring (or when alerts are
muted), `useEvents` ([useEvents.ts](../web/src/composables/useEvents.ts),
polled every 10 s while visible and in the full layout, with `now_ms` skew
alignment) shows an alert/incidents toggle pill (and muted badge when snoozed)
in the `System Resources` header; toggling it expands `#incidents`
([IncidentTimeline.vue](../web/src/components/IncidentTimeline.vue)) with
active/resolved status badges, mute indicator, durations, and the top processes
captured at onset.

**Keyboard shortcuts** (ignored while typing in form inputs or while locked by
`AuthGate`): `L` toggles live/static mode, `T` cycles Dark / Light / Auto
theme, `I`
toggles the Incidents drawer, `Space` pauses/resumes live chart scrolling, and
`1`–`4` select the `30s`, `1m`, `5m` and `15m` chart timeframes.

## The compact layout

[useCompactLayout.ts](../web/src/composables/useCompactLayout.ts) gives
`compact = framed && window.innerWidth < 900` (`FULL_FROM_PX`, CSS px);
its resize listener is added only in the window. The full dashboard's
window opens at 1180×760 (scaled for DPI) or where it was last, with a
minimum of 360×300, so the compact layout appears only when the window is
made narrower. The navbar is then 32 px tall (40 px otherwise in the
window) without the node chip, and `html.vigil-compact` hides the footer.

[CompactDashboard.vue](../web/src/components/compact/CompactDashboard.vue)
is one column of `CompactCard` rows, "live" meaning the same as above:

| Card | Shows | Sparkline (`history`) |
|---|---|---|
| Platform | `data.platform.distro` and logo, kernel, uptime shortened ("1 day, 6 hrs, 6 mins, 4 secs" → "1d 6h 6m 4s") | — |
| CPU | live `cpu.name`, `usage`, `freq` (GHz from 1000 MHz, hidden at 0), `cores`, `temp` when above 0; expandable per-core bar grid (`cpu.per_core[]`, remembered under `vigil:compact-cpu-cores-open`, skipped while collapsed) | `cpu`, floor 25 |
| GPU, with a card | `gpuModel(name)`, `usage`, `mem.used`/`total`, `temp` when above 0 | `gpu`, floor 25 |
| Memory | `memoryName(mem)`, `percent` with a bar, used/total/free, plus `swap` used when ≥ 0.05 GiB | `mem`, fixed 0–100 |
| Disk, one per `shownDisks` entry | `diskName` ("C: · Games", trailing backslashes trimmed), `percent` with a bar, used/total, throughput, and drive `temp` when reported | `disks[mountpoint]`, floor 1 MiB/s |
| Network | ↓ `rx`, ↑ `tx`, adapter count; expandable per-interface list (`network_interfaces[]` with link speed, live rates and non-zero drop/error badges, remembered under `vigil:compact-net-interfaces-open`, skipped while collapsed) | `tx` and `rx` use two violet tones on one scale, floor 64 KiB/s |
| Battery, when present | charge `%` with a bar, power state and remaining time (hidden on desktops) | — |
| Services, Top processes | `CompactServices`, `CompactProcesses` | — |

CPU, GPU and drive temperatures use the current snapshot's `temp_thresholds`
(inclusive `>=`, via `mapTemperatureColor` and `mapDriveTemperatureColor`),
taking green when normal, amber at warning and red at critical. Older payloads
without `temp_thresholds` fall back to the defaults documented in
[Configuration](../README.md#configuration) (CPU 75/90 °C, GPU 80/92 °C,
drive 55/65 °C).

Utilisation readings in both layouts use the current snapshot’s
`usage_thresholds`. Normal values use violet meters, while warning and
critical values take amber and red. Older payloads use the standard
thresholds documented in [Configuration](../README.md#configuration).

**Disks.** The list is `realtime.disks` when live and non-empty, else
`data.disks`. `shownDisks` ([hardware.ts](../web/src/utilities/hardware.ts))
drops entries with no size, `/dev/loop*` devices and devices already
listed. A disk's throughput is its own `io` (reads + writes); a disk
without `io` uses the machine's `disk_io` when it is the only one shown,
and otherwise has no rate and no sparkline. With no disks listed there is
one Disk card for `disk`, with all-disk I/O and the `diskIo` series.

**Sparklines** ([SparkLine.vue](../web/src/components/compact/SparkLine.vue))
are a 100×28 viewBox stretched to the card, with a 1.5 px non-scaling
stroke (`curveMonotoneX`) over a fill fading from 0.16 opacity, the
newest reading at the right edge of 60 slots. The top of the scale is
`max` when given, else the larger of 1.15 × the tallest reading and
`floor`. They are recomputed when the store changes and use no frame loop.

**Top processes** ([CompactProcesses.vue](../web/src/components/compact/CompactProcesses.vue))
shows five rows, with View all for the rest (remembered in `localStorage`
under `vigil:compact-processes-all`). CPU, the default order,
lists `processes_by_cpu` (or `processes` from a collector without it);
Memory lists `processes`; GPU lists `processes_by_gpu` and is a button
only while that list is non-empty, falling back to CPU if it goes. The
GPU column appears only when some row carries `gpu`. CPU is shown divided
by `cpu.cores`, a share of the whole machine. Bars are a share of the
busiest row, at least 2%, measured against at least 1% for CPU and GPU so
an idle machine fills no bars.

The native compact window ([compact/](../src/compact/)) was copied from
this layout, and its wording mirrors these components.

## Service checks

[useProbes.ts](../web/src/composables/useProbes.ts) serves `ServiceStatus`
(full) and `CompactServices` (compact); only one is mounted at a time. On
mount it GETs `/probes` with `cache: "no-store"` and `credentials: "same-origin"`.
When checks are configured it polls every 30 s until unmount and runs a 1 s
clock for "Ns ago"; when `/probes` returns an empty list, both timers stay
stopped so fresh installations with no configured checks incur zero idle
polling or clock ticks (until a manual **Recheck** or remount finds checks).
Both timers also pause while `document.hidden` is true or while the auth gate
is locked (aborting any in-flight request), resuming when visible or unlocked
again and refreshing at once if stale; unmounting aborts any in-flight request.
On the collector, `ProbeRunner` deduplicates concurrent requests and caches
completed sweeps for 15 s (invalidated immediately when Settings saves checks).

A check is Offline if not `ok`, Slow if `latency_ms` ≥ 800, else Online.
The summary reads Checking (before the first response), Not configured (loaded
with no checks), All Down or "N Down" if any are offline, Degraded if any are
slow, else All Operational. If `/probes` returns 401,
`useAuthStore().requireAuth()` opens `AuthGate` without writing an offline row;
any other failure shows one offline row named "probe service". `ServiceStatus`
shows a clean empty state when no checks are configured (with a contextual
**Configure in Settings** action in WebView2 or dev control mode, a
`settings.json` hint in public browsers, and a manual **Recheck** button),
renders clickable links only for `http(s)://` URLs (showing `tcp://` targets as
plain text with a `TCP` badge), colours HTTP status badges by match outcome
(highlighting mismatches critically with tooltips such as
`HTTP 302 (expected 200)` and showing `expected …` or `HTTP <code>` on failure,
while colouring explicitly expected `4xx`/`5xx` successes green), displays
optional TLS expiry (`TLS Nd`) and
rolling uptime percentage badges, and replaces the latency bar with a compact
30-tick history strip once at least two samples have been collected.
`CompactServices` is hidden while there are no results, mirrors the critical
mismatch pill and offline HTTP detail, and lists only slow and
offline checks until its header is pressed (its expanded state is remembered in
`localStorage` under `vigil:compact-services-open`).

## Charts and the shared frame clock

A page that redraws on every display frame measured about one whole core
(see [ARCHITECTURE.md](./ARCHITECTURE.md#the-window-and-the-control-api)).
So everything that moves on a chart draws from one clock,
[frame-loop.ts](../web/src/utilities/frame-loop.ts). It draws every
`DRAW_EVERY_MS` (1000/30): it sleeps with `setTimeout` until about half a
60 Hz frame before a drawing is due, takes one `requestAnimationFrame`,
and runs every registered drawer in that frame (one up to `EARLY_MS`,
4 ms, early still counts). It asks for no frames while nothing is
registered or `document.hidden` is true, and rests on `visibilitychange`
to hidden. The full dashboard's window hides its WebView2 control when
minimised, which is what makes the page hidden there.

| Export | Does |
|---|---|
| `onFrame(draw)` | Registers a drawer; returns its stop function |
| `frameLoop(element, draw)` | The same, but only while `element` is on screen (`IntersectionObserver`); `stop()` ends it for good |
| `tween(ms, step)` | Runs `step` from 0 to exactly 1 (finishing on 1 at once if `ms` is not a positive finite number), then leaves the clock; returns a function that cuts it short |
| `easeToward(from, to, elapsedMs)` | Moves 15% of the way per 60 Hz frame's worth of time, so easing keeps its pace at any draw rate |

| Chart | Clock | Behaviour |
|---|---|---|
| `RealtimeLineChart`, `NetworkTrafficChart`, `DiskIoChart` | `frameLoop` | Sample their props every 500 ms (`30s` / `1m`) or 1 s (`5m` / `15m`) with `setInterval` into the selected window plus 4 sample steps (halting scroll and sampling while `paused`), seeding from `longHistory` on mount, resize, timeframe switch, or history hydration (via lazy getter props — zero per-tick allocations); draw with a synthetic point at "now" without copying arrays; render interactive hover crosshair, flipping tooltip and `avg · peak` readout directly via D3 DOM updates (zero Vue reactivity); on `5m` / `15m` windows, throttle sub-pixel SVG path redraws and min/max-decimate vertices to ~1.5× plot width; x ticks adapt to window and width (`%H:%M` on `5m` / `15m`); network and disk I/O scale to 1.2 × the larger of the visible maximum and 64 KiB/s, eased; CPU, GPU and memory have a fixed range (or `0–100 °C` in Temps mode) |
| `GaugeChart` | `tween` | 700 ms ease-out cubic to each new value; 270° arc from 135°, 31 ticks; coloured by the current snapshot's `usage_thresholds` (normal violet, warning amber, critical red) |
| `BarChart` | `tween` | Top 10 by value; 800 ms intro on mount or when data first arrives |
| `PieChart` | `tween` | Donut; more than 7 slices become the top 6 + Other; 900 ms intro on mount or when data first arrives |
| `SparkLine` | none | Recomputed from the store |

Rules for a new chart:

- Draw from `frameLoop`, `onFrame` or `tween`, never a
  `requestAnimationFrame` loop or a redrawing `setInterval` of its own,
  and stop it on unmount.
- Take readings on their own timer or from props; draw from the clock.
  Ease with `easeToward`, not a fixed step per frame.
- Keep always-running CSS animations to `transform` and `opacity`.
- Don't put `backdrop-filter` on anything a chart sits inside: it is
  worked out again for the whole element on every frame drawn in it.
  `.panel-card` has none on purpose.

Icons are drawn with `<font-awesome-icon>` from the library in
[icons.ts](../web/src/utilities/icons.ts), the readouts' ↓ and ↑ arrows
included; an icon has to be added there to be drawn. Nothing converts
`<i class="fa-…">` tags (there is no `dom.watch()`), so use the component.

## Theme

`body[data-theme]` selects the graphite or light palette in
[the dashboard styles](../web/src/assets). The full and compact layouts
use violet for controls and normal telemetry. [The branding guide](../web/BRANDING.md)
describes the shared web and native palette.

`theme.load()` applies the saved preference (`"dark"`, `"light"`, or
`"auto"`), defaulting to dark when none is stored. In `"auto"` mode,
standalone browsers resolve the active palette from
`window.matchMedia("(prefers-color-scheme: dark)")` and subscribe to live
change events; inside WebView2, `start_in_prefs` and native `vigil:theme`
broadcasts from `WM_SETTINGCHANGE` supply the authoritative Windows
`AppsUseLightTheme` palette. The navbar's 3-stop segmented selector calls
`theme.choose(mode)` directly, while the `T` keyboard shortcut calls
`theme.toggle()` (`dark` → `light` → `auto` → `dark`); both call `set()`
and then notify the window with `theme:dark`, `theme:light`, or
`theme:auto` (a no-op in a browser). `theme.set(mode, activeOverride?)`
tells no one; the window's `vigil:theme` event calls it, so the page and
the native windows never echo each other.

## Display temperature unit

The `tempUnit` store ([tempUnit.ts](../web/src/stores/tempUnit.ts)) and
[temperature.ts](../web/src/utilities/temperature.ts) control whether
temperatures display in `°C` (default) or `°F` across `CpuDetail`,
`GpuDetail`, `DiskList`, `CompactDashboard`, and Temps-mode
`RealtimeLineChart` (converting both live points and historical seeds, and
switching the Y-axis domain between `[0, 105]` and `[30, 225]`). All wire
payloads, `longHistory` buffers, CSV exports, diagnostics summaries,
`SettingsView` thresholds, and threshold colour-band evaluations stay
canonical in `°C`. The navbar's `°C`/`°F` segmented pill (and the toggle in
`SettingsView`'s Thresholds header) call `tempUnit.choose(unit)`, persisting
to `localStorage.tempUnit` and posting `temp-unit:c` / `temp-unit:f` in
WebView2; `tempUnit.set(unit)` applies native `vigil:temp-unit` updates
without echoing back.

## Native IPC

[useWindowFrame.ts](../web/src/composables/useWindowFrame.ts) sets
`framed` when `window.ipc.postMessage` exists, which only the full
dashboard's window provides. It is fixed when the module loads; tests
that need the window set `window.ipc` and re-import with
`vi.resetModules()`. `ask(word)` posts a word, and does nothing in a
browser. The other side is [window.rs](../src/window.rs).

| Page to window (`window.ipc.postMessage`) | Sent by | The window |
|---|---|---|
| `state` | `useWindowFrame`, on first use | Answers with `vigil:window` |
| `minimize`, `maximize`, `close` | Caption buttons (`maximize` also on a double press on the bar) | Minimises; maximises or restores; closes, saving its place, with Vigil left in the tray |
| `drag` | A press on an empty part of the bar | Starts a move, as a title bar would (`HTCAPTION`) |
| `resize:top`, `resize:top-left`, `resize:top-right` | The 4 px top edge and 10 px top corners, while not maximised | Starts a resize (`HTTOP`, `HTTOPLEFT`, `HTTOPRIGHT`) |
| `settings` | The gear | Opens the native Settings window |
| `updates` | The navbar update chip (when an unskipped release is available, downloading or ready) | Opens the native Settings window straight to About / Updates |
| `theme:dark`, `theme:light`, `theme:auto` | The theme selector or `T` shortcut | The compact window and Settings follow; the mode is saved in `window.json`, and `theme:auto` reconciles the page with Windows' authoritative `AppsUseLightTheme` |
| `temp-unit:c`, `temp-unit:f` | The navbar or Settings `°C`/`°F` toggle | The compact window, Settings, and tray hover tooltip follow, and `window.json` saves `temp_unit` |

| Window to page | When | The page |
|---|---|---|
| `vigil:window` event, `detail: { maximized }` | In answer to `state`, and whenever the window is resized, restored or maximised | Updates `maximized`: the caption icon and the resize edges |
| `vigil:theme` event, `detail: { mode, active }` | The compact window or Settings changes theme mode, or Windows broadcasts a live `WM_SETTINGCHANGE` flip while in `Auto` mode | `App.vue` calls `theme.set(mode, active)` without posting back |
| `vigil:temp-unit` event, `detail: 'c' \| 'f'` | The compact window or Settings changes the display temperature unit | `App.vue` calls `tempUnit.set(unit)` without posting back |
| Initialisation script `start_in_prefs` | Before the page's scripts, once per window session (sessionStorage `vigil:themed` and `vigil:temp-unit-seeded`) | Writes `localStorage.theme` = `{ theme, active }` and `localStorage.tempUnit` = `{ unit }` from the native windows' saved choices so the page starts in sync and reloads preserve later edits |

The window opens links that leave the page's origin in the default
browser and denies new windows (a `target="_blank"` web link opens in the
browser too). Devtools are on only in debug builds.

## The Settings page and the control store

[SettingsView.vue](../web/src/views/SettingsView.vue) is the web version
of the native Settings window, over the control API
([control.rs](../src/server/control.rs); routes in
[ARCHITECTURE.md](./ARCHITECTURE.md#the-window-and-the-control-api)).

**When it is reachable.** `control.detect()` GETs `/control/status`,
sharing any in-flight request across concurrent callers, and remembers
definitive answers: `available` is true for a JSON body with a string
`version`, and cached false for non-matching 200 or 4xx answers, while
transient network or 5xx errors leave `available` unknown so a later call
can try again. Only the private listener has
`/control`; the public server answers 404 there rather than serving the
page, so a page served by the public server never shows a gear and its
`/settings` redirects to `/`. In the full dashboard's window the gear asks
for the native Settings window instead. So the page is reached only in
development, in a browser on a private listener opened with
`VIGIL_CONTROL_PORT` and `VIGIL_CONTROL_TOKEN`: through `npm run dev`
given the same two, or by opening that listener at
`/control/session?token=…&next=settings` (see the README's
[Development](../README.md#development) section). There the gear is a
link to `/settings` and back.

**The control store.** `call()` uses `fetch` with `cache: "no-store"` and
throws `ControlError` with the collector's own `{"error": …}` text, "The
request failed (N).", or "Vigil isn't answering. It may have been
closed." on a network failure. Besides `detect()` it has
`refreshStatus()`, `loadSettings()`, `save(changes)` (a PUT of the keys
given, keeping the `{settings, status}` that comes back), `server(action)`
(start, stop or restart; on failure it re-reads the status, which carries
the reason), `pollLogs()` (lines after `newestLog`, starting again when the
collector's count goes backwards, at most `MAX_LOG_LINES` = 2000, as the
collector keeps), `open("logs" | "settings" | "browser")` (the folder
that holds `app.log`, behind the Logs section's "Open log folder"; the
settings file; the dashboard in the default browser), `testAlert(payload?)`
(`POST /control/alerts/test`), `snoozeAlerts(minutes)`
(`POST /control/alerts/snooze`, updating `status.alerts_snoozed_until_ms`), the
updater actions (`refreshUpdate()`,
`checkUpdates()`, `downloadUpdate()`, `cancelUpdate()`, `installUpdate()`,
`setUpdatePrefs(payload)`, `openUpdateFolder()`, plus `hasActionableUpdate`
getter that suppresses skipped versions), and `quit()`. `SiteNavbar.vue`
refreshes update state once when `control.available` turns true (with one
7 s follow-up after the collector's 5 s startup check) and shows a compact
update chip beside the Settings button whenever an unskipped update is
available, downloading or ready.

**The page.** Eight sections: Server, Connections, Logs, Thresholds, Alerts
& Notifications, Service checks, About, and Updates (`#updates`, shown when
`/control/update` answers). It polls status, logs and update state every 2 s
(`POLL_MS`), skipped while the page is hidden, and polls `/control/update`
every 300 ms strictly while an update check, download or install is active;
it shows a banner when Vigil stops answering, and if the initial load failed,
the poll retries loading settings and filling the forms once Vigil answers
again. Each form
is compared with the running status (Server) or the saved settings (the
rest), and only changed keys are sent. Validation mirrors the collector's
`validate` (port 1–65535, optional `api_token` cookie-safe printable ASCII
up to 256 chars with no spaces, `"`, `,`, `;` or `\`, limit 0–10000, interval
0.1–3600 s, timeout 0.1–120 s, at most 50 checks, names required, addresses
starting with `http://`, `https://` or `tcp://host:port` in any letter case,
optional HTTP/HTTPS-only `expected_status` validated via `probe-status.ts` for
up to 16 comma-separated 3-digit codes `100`–`599`, inclusive ranges or
`1xx`–`5xx` classes,
utilisation pairs
`0 < warning < critical <= 100`, temperature pairs
`0 < warning < critical <= 150`, alert sustain `1–3600` s, cooldown
`0–86400` s, optional `http(s)://` webhook URL and format, optional
printable-ASCII `webhook_authorization` header up to 1024 characters without
line breaks, and per-rule alert toggles under `alerts.rules`). Saved `"WARN"`
log levels are shown as `WARNING`. Scrolling up in the log pauses Follow;
scrolling back to the bottom turns it on again. Success notes clear after
4 s; errors stay. The Server form follows address and port changes made
elsewhere unless it has an unsaved edit.

## Tests

Unit tests use Vitest with jsdom and sit beside the code in `__tests__`
folders. CI runs, in `web/`:

```sh
npm run type-check                               # vue-tsc
npx vitest run --environment jsdom --root src/   # unit tests, once
npm run build-only
npm run test:e2e                                 # Playwright smoke test in Chromium
```

`npm run test:unit` is the same Vitest run in watch mode. The specs cover
the stores (system: patching, history and its cap, GPU and per-disk
series, older payloads, process chart aggregation, and the connection:
the back-off, failed `/system` and `POST /worker` calls, malformed
non-object frames, the quiet-feed watchdog, switching modes, stopping,
answers for an earlier try; auth: status check, `AuthGate` sign-in without
corrupting `loading.loaded`, `POST`/`DELETE /auth`, error handling; control:
detect deduplication and retry on transient errors, save, errors, logs, and
all updater actions + skipped-version suppression;
theme: default, dark/light/auto cycle, matchMedia Auto listener, IPC, no echo; tempUnit: default, toggle, IPC, no echo; loading), `useCompactLayout`,
`useProbes` (visibility pause/resume, empty-probe idle timer suppression and manual refresh, 401 auth locking, unmount abort),
`useEvents` (poll cadence, skew alignment, snooze state, auth pause),
`plugins/http` (query params, network and HTTP error propagation), the
utilities (`frame-loop` with fake timers, `csv-export` RFC 4180 serialisation,
`diagnostics` Markdown/JSON export and probe URL sanitisation, `probe-status`
expected HTTP status normalisation and validation, `hardware`,
`format-size`, `format-rate`, `temperature`, `usage`, `color-map`, `icons` library
completeness, `chart-window` hover/summary helpers), the live
charts' readout arrows, pause behaviour and unmount/intro lifecycle
(`NetworkTrafficChart`, `DiskIoChart`, `RealtimeLineChart`, `BarChart`,
`PieChart`), `IncidentTimeline` (snooze pill & incident rendering),
`SettingsView` (initial-load recovery, `WARN` normalisation, log scroll follow,
stable check row keys, `api_token`, `tcp://` & `expected_status` validation, maintenance alert
mute/resume controls, per-rule alert toggle diffs, webhook authorisation header
validation and `Send test` forwarding, and the Updates card across available,
downloading, ready and error states),
and the components `CompactDashboard` (expandable per-core CPU and network
interface drawers with `localStorage` persistence), `CompactProcesses`,
`CompactServices` (expanded persistence and expected-status mismatch pills), `ServiceStatus` (initial loading, empty states across browser/WebView2/control modes, expected-status match/mismatch badges, and in-flight Recheck button), `CpuDetail`, `GpuDetail`,
`UsageDetail`, `PlatformDetail`, `DiskList`, `StatCard`, `DataTable` (first order,
column sort direction, a sort kept through new data, optional-key column
alignment, an empty list), `PageHeader` and `PageLoading`.
Nothing tests `GaugeChart`, `SparkLine`, `SiteNavbar` or `useWindowFrame`.

`npm run test:e2e` runs the Playwright smoke test
[e2e/dashboard.spec.ts](../web/e2e/dashboard.spec.ts) in headless
Chromium, the only project, with the `list` reporter.
[playwright.config.ts](../web/playwright.config.ts) starts Vite's dev
server on port 8888 with `VIGIL_COLLECTOR_URL=http://127.0.0.1:9`, where
nothing listens, so a call the test doesn't answer fails rather than
reaching a real collector. Outside CI it uses a dev server already on
8888 instead, with that server's own proxy. The test answers `/system`,
`/probes`, `/events`, `/history`, `/auth/status`, `/worker`, `/control`
(404, as on the public server) and the `/connect` WebSocket itself, in
the browser. Every test also checks that the page threw nothing. The nine
tests:

- **Live:** the LIVE chip, the four stat cards, every section header, the
  uptime from the feed, the service row, the readouts' arrows and three
  gauges.
- **Static**, from the mode remembered in `localStorage`: the STATIC
  chip, the cards without the live charts, no `/worker` call and no
  socket.
- **Live ↔ static switching:** toggling the navbar connection switch
  closes the WebSocket, hides the live charts, updates `localStorage` to
  `"http"`, and switching back opens a fresh worker id and socket.
- **Threshold colouring in the compact window:** at 420×650 with
  `window.ipc`, the title-bar status dot and assistive text, and live
  `usage_thresholds` applying critical styling to the CPU compact card.
- **Reconnect after a close:** LIVE, RECONNECTING with the cards kept on
  `/system`'s answer, then LIVE again after a second `/system` read and
  worker id.
- **Reconnect after the feed goes quiet:** the page closes the silent
  socket itself and is LIVE again on a second worker id.
- **Empty probes state:** when `/probes` returns `[]`, `Service Status`
  displays `Not configured` and the clean empty-state card with a single
  initial fetch.
- **Custom expected HTTP status:** verifies an explicitly expected `401`
  renders online (`code-2xx`) while a mismatched `302` expecting `200`
  renders offline (`code-mismatch`) with `expected 200`.
- **Temperature unit toggle (`°C` / `°F`):** switches the navbar unit pill
  to `°F`, verifies CPU card and Temps-mode chart convert cleanly, and
  confirms `localStorage.tempUnit` persists across a page reload.

Run `npx playwright install chromium` once first locally. CI runs
`npm run test:e2e` automatically in the `dashboard` job with a cached
Chromium install. Where Playwright's own Chromium won't install (seen
with very new Node.js versions), the suite also runs in an installed
Google Chrome, with a config of your own that extends
`playwright.config.ts` and sets `use.channel` to `"chrome"`.

## Development workflow

```sh
cd web
npm ci
npm run dev          # http://localhost:8888, hot reload
```

It needs Node.js 20.19 or newer (`engines` in `package.json`).
[vite.config.ts](../web/vite.config.ts) forwards the API to a collector:

| Path | To |
|---|---|
| `/system`, `/network`, `/history`, `/events`, `/probes`, `/metrics`, `/auth`, `/worker`, `/connect` (WebSocket) | `VIGIL_COLLECTOR_URL`, default `http://127.0.0.1:4500` |
| `/control` | `http://127.0.0.1:$VIGIL_CONTROL_PORT`, only when `VIGIL_CONTROL_PORT` and `VIGIL_CONTROL_TOKEN` are both set; adds `authorization: Bearer $VIGIL_CONTROL_TOKEN` and rewrites the `Host` header so the private listener's checks pass |

The config loads every variable, not only `VITE_*`, from `web/.env` and
the shell, and the shell wins; [.env.example](../web/.env.example) lists
every one the page and the dev server use. `VITE_*` values are read when
`npm run dev` starts and when a build runs. To work on the Settings
page, start the collector with the same two control variables (the
README's [Development](../README.md#development) section has the
commands).

The collector's [build.rs](../build.rs) builds the dashboard for
`cargo build`: `npm ci` when `web/node_modules` is missing, then
`npm run build-only` with `VITE_APP_VERSION` set. Cargo reruns it, and
with it the dashboard build, when `web/src`, `web/public`, `index.html`,
`package.json`, `package-lock.json`, `vite.config.ts` or `web/.env`
change, when the layouts in `ui/` or their fonts change, when
`VIGIL_SKIP_WEB_BUILD` or Slint's `SLINT_*` variables change, and, for
Windows targets, when `Cargo.toml` or `SOURCE_DATE_EPOCH` changes.
`VIGIL_SKIP_WEB_BUILD=1` reuses an existing `web/dist`.

- **Debug builds** (`cargo run`) read `web/dist` from disk on each
  request, so `npm run build-only` while the collector runs shows on the
  next reload. **Release builds** embed it. With no
  `web/dist/index.html`, `GET /` answers 404 "dashboard missing".
- Files under `assets/` are fingerprinted and served as immutable;
  everything else is revalidated, so a new build shows on the next load.
- `npm run build` (not `build-only`) also type-checks and, through
  `prebuild`, rewrites the tracked `src/version.ts` from
  `web/package.json`. `build.rs` uses `build-only` so it never touches
  `web/src`, which would rerun it on every cargo invocation.
