# Vue Dashboard, Charts & Testing Reference

Reference details for the `vigil-web-dashboard` skill.

## 1. Shell, Routing & Layout Modes

- `web/index.html` sets `<body data-theme="dark">` so first paint is dark.
- `App.vue` synchronously calls `theme.load()` and sets `html.vigil-window`
  when `useWindowFrame().framed` is true (`window.ipc?.postMessage` exists),
  and reactively toggles `html.vigil-compact` from `useCompactLayout().compact`
  (`framed && window.innerWidth < 900`).
- `z-index` layering: `PageLoading` (`1020`) < browser `SiteNavbar` (`1030`) <
  window `SiteNavbar.is-window` (`1060`). Keep controls usable even while the
  loading overlay is up.
- Routes (`web/src/router/index.ts`):
  - `/` (`dashboard` → `DashboardView`)
  - `/settings` (`settings` → lazy `SettingsView`, `beforeEnter` checks
    `await useControlStore().detect()`, else redirects to `/`)
  - fallback `/:pathMatch(.*)*` → `/`
- `App.vue` listens to `pagehide` (`system.stop()`) and `pageshow` (reconnects
  if `event.persisted` and a feed was running).

## 2. Data Path, Reconnect Back-Off & Quiet-Feed Watchdog (`stores/system.ts`)

- Views read `system.live ? system.realtime : system.data`; `platform` and
  `user` always come from `data`, and `uptime` prefers `realtime.uptime ??
  data.platform.uptime`.
- **Live try (`tryLive`)**: `GET /system` (via `this.http`, returns `null` on
  error) → `POST /worker` (via native `fetch`, returns 5 s single-use ID) →
  `markRaw(new WebSocket(url + "?id=" + id))`.
- **Back-off (`retryLive`)**: `RETRY_FIRST_MS = 1_000` doubling to
  `RETRY_LONGEST_MS = 30_000` (`1, 2, 4, 8, 16, 30, 30…` s), reset on first
  good frame.
- **Quiet-feed watchdog**: `QUIET_GAPS = 3`, `QUIET_SHORTEST_MS = 10_000`,
  `GAPS_WEIGHED = 3`. First frame waits at most 10 s after `onopen`; once gaps
  are known, waits `max(10_000, 3 * max(last 3 gaps))`. If `frameGaps` is empty
  on frame 1 (unknown push interval up to 3600 s), no timer is set until frame
  2; borrowed gaps from a prior socket clear on timeout so a lengthened
  `ws_push_interval` is learned automatically.
- **Persistence**: `localStorage["system"]` persists `{ connectionType }`,
  which overrides `VITE_CONNECTION_TYPE` after the first visit to an origin.
  Clear `localStorage` when testing default connection modes.
- **History ring buffers**: `HISTORY_LENGTH = 60` readings updated only in
  `liveUpdate`: `cpu`, `gpu`, `mem`, `diskIo`, `rx`, `tx`, and `disks` (rebuilt
  per frame, keyed by `mountpoint`).

## 3. Shared Frame Clock & Chart Contracts (`utilities/frame-loop.ts`)

| Export | Behaviour |
|---|---|
| `onFrame(draw)` | Registers drawer on the shared 30 FPS (`1000/30` ms) clock; sleeps with `setTimeout` until ~8.3 ms before due, then requests one `rAF`. Automatically rests when `drawers.size === 0` or `document.hidden`. Returns stop function. |
| `frameLoop(el, draw)` | Same as `onFrame`, gated by `IntersectionObserver` so off-screen charts stop drawing. Returns `{ stop() }`. |
| `tween(ms, step)` | Drives `progress` from `0` to exact `1` via `performance.now()`, unregistering before final `step(1)`. Guard `ms <= 0` so `0 / 0` never produces `NaN`. Returns cancel function. |
| `easeToward(from, to, elapsedMs)` | Exponential smoothing (`15%` per 60 Hz frame) independent of actual draw FPS. |

- Live D3 charts (`RealtimeLineChart`, `NetworkTrafficChart`, `DiskIoChart`):
  sample props every 500 ms into a 30 s + 2 s window, add a synthetic `"now"`
  point, fade X ticks within 32 px of edges, and rebuild on `useResizeObserver`.
  Pause/avoid wasteful updates when hidden, and guard `useResizeObserver`
  against null refs / `observer.disconnect()` on unmount.
- `GaugeChart`: 270° SVG arc, 31 ticks, 700 ms ease-out cubic `tween()`, styled
  by `:class="'usage-' + band"` (`normal | warning | critical`).
- `BarChart` / `PieChart`: pure Vue SVG/Grid with `tween()` intros; avoid
  re-running 0% intro animations on mere rank swaps in live mode.
- `SparkLine`: pure computed D3 `curveMonotoneX` SVG (`100×28` viewBox,
  `non-scaling-stroke`), no frame loop.

## 4. Vitest & Playwright Testing Patterns

### Unit Tests (`npx vitest run --environment jsdom --root src/`)
- **Pinia setup**: bare `setActivePinia(createPinia())` does **not** run
  `main.ts` plugins (`store.http` or `pinia-plugin-persistedstate`). Either
  assign `system.http = { get } as unknown as HttpMaker` manually or use
  `createTestingPinia({ createSpy: vi.fn, stubActions: false })`.
- **Module-level latches (`useWindowFrame`, `useCompactLayout`, `theme`)**:
  `window.ipc` and `document.body` are captured at module import time. Always
  call `vi.resetModules()`, set/delete `(window as { ipc?: unknown }).ipc`,
  then dynamically `await import(...)`.
- **D3 charts & `ResizeObserver`**: jsdom lacks `ResizeObserver`. Stub
  `vi.stubGlobal("ResizeObserver", ...)` in `beforeEach` and restore with
  `vi.unstubAllGlobals()` in `afterEach`; always unmount mounted wrappers so
  intervals and frame loops do not leak across specs.
- **Fake timers (`system.spec.ts`, `frame-loop.spec.ts`)**: use
  `vi.advanceTimersByTimeAsync(...)` + a microtask drain helper for async WS
  reconnect/watchdog tests; restore `document.hidden = false` in `afterEach`.
- **Icons (`ReadoutArrows.spec.ts`)**: import `@/utilities/icons`, check
  `findIconDefinition({ prefix: "fas", iconName })`, and assert no raw `<i>`
  tags exist.

### Playwright E2E (`npm run test:e2e`)
- `web/e2e/dashboard.spec.ts` mocks `/system`, `/probes`, `/worker`,
  `/control*` (404), and `/connect` WebSocket in the browser (`page.route` /
  `page.routeWebSocket`).
- Every test should attach `page.on("pageerror")` / `console` error checks
  (`errors(page)`) and clean up mock intervals in `test.afterEach`.
- Run `npx playwright install chromium` once before first use. Ensure nothing
  else is bound to port `8888` locally so Playwright starts Vite with
  `VIGIL_COLLECTOR_URL=http://127.0.0.1:9`.

## 5. Build-Time Environment & Dev Proxy (`vite.config.ts`)

- `VIGIL_COLLECTOR_URL`: dev proxy target for `/system`, `/network`, `/probes`,
  `/worker`, `/connect` (default `http://127.0.0.1:4500`).
- `VIGIL_CONTROL_PORT` + `VIGIL_CONTROL_TOKEN`: when both are set, proxies
  `/control` to `127.0.0.1:<port>` with `Authorization: Bearer <token>` and
  `changeOrigin: true` (rewriting `Host` to satisfy `control::guard`).
- `VITE_APP_VERSION`: injected by `build.rs` from `CARGO_PKG_VERSION`; falls
  back to `web/src/version.ts` under `npm run dev`.
- Debug Rust binaries serve `web/dist` directly from disk on each request, so
  `npm run build-only` updates a running `cargo run -- --foreground` on browser
  reload without rebuilding Rust.
