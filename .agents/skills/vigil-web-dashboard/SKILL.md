---
name: vigil-web-dashboard
description: >-
  Use this skill when modifying Vigil's Vue 3 + TypeScript dashboard under web/
  (views, components, D3/SVG charts, Pinia stores, composables, utilities,
  SCSS styles, Vitest unit tests, or Playwright E2E tests).
---

# Vigil Web Dashboard

Follow this runbook when working on the Vue 3 + TypeScript dashboard in `web/`.
The built bundle in `web/dist` is embedded into release binaries via
`rust-embed` (and served live from disk in debug builds) and runs in browsers,
inside the Windows WebView2 window, and under `npm run dev`.

Read [Dashboard, Charts & Testing Reference](./references/dashboard-charts-and-testing.md)
before editing stores, charts, styling, or tests.

## Procedure

### 1. Preserve chart & rendering performance invariants

1. **Shared 30 FPS clock (`web/src/utilities/frame-loop.ts`)**: never write a
   standalone `requestAnimationFrame` loop or redrawing `setInterval`. Always
   use `frameLoop(element, draw)`, `onFrame(draw)`, or `tween(durationMs,
   step)`, ease values with `easeToward(from, to, elapsedMs)`, and stop them in
   `onUnmounted`.
2. **Cancel mount-time rAFs**: if scheduling an initial `draw()` via
   `requestAnimationFrame` in `onMounted`, save the handle and call
   `cancelAnimationFrame` in `onUnmounted` so fast unmounts cannot leak timers.
3. **Avoid double-easing and expensive compositing**:
   - Do not combine JS `tween()` animation with a CSS `transition` on the same
     property (e.g. `width`).
   - Never add `backdrop-filter` to any container wrapping a live chart
     (`.panel-card` omits it deliberately).
   - Prefer tree-shakeable named imports from `d3` (as in `SparkLine.vue`) over
     `import * as d3`, and avoid importing from `lodash` where plain JS suffices.

### 2. Follow Pinia store, transport, and IPC rules

1. **Pinia `$patch` deep-merge trap**: object `$patch` retains keys that are
   absent from newer payloads. Always overwrite optional/omitted fields
   (`usage_thresholds`, `processes`, `processes_by_cpu`, `processes_by_gpu`,
   `disks`, `uptime`) explicitly after `$patch`. Wrap non-reactive browser
   handles such as `WebSocket` in `markRaw()`.
2. **Defend `onmessage` and `attempt` guards**: validate parsed JSON is a
   non-null object before passing it to `liveUpdate()`, and keep the `attempt`
   generation check in every async step of `tryLive`/`readStatic`.
3. **WebView2 IPC contracts**: never rename the `theme` store ID, its
   `localStorage` persisted keys (`{ theme, active }`), `sessionStorage` key
   (`vigil:themed`), `WindowAsk` strings, or `vigil:window`/`vigil:theme`
   events without updating `src/window.rs` in the same change. Keep
   `theme.set()` IPC-free so native ↔ web sync never echo-loops.
4. **Compact mode is WebView2-only**: `useCompactLayout` activates only when
   `framed && window.innerWidth < 900`. Never switch browser users to compact
   mode accidentally. Keep sparkline history in Pinia (`system.history`) so it
   survives layout switches.

### 3. Icons, theming, and Settings parity

1. **Font Awesome SVG Core**: there is no `dom.watch()`. Never write raw
   `<i class="fa-...">` elements — always render `<font-awesome-icon>` AND
   register the icon in `web/src/utilities/icons.ts` (and mirror bespoke icons
   like `fa-gpu-card` in `ui/icons.slint`).
2. **Theming & utilisation bands**: both light (`body`) and dark
   (`body[data-theme="dark"]`) CSS custom properties live in
   `web/src/assets/dark.scss`. Consume tokens directly without duplicating
   `body[data-theme="dark"]` blocks in components. Classify CPU/GPU/memory/disk
   utilisation with `usageBand(val, metric, system.usageThresholds)` and
   `.usage-${band}` / `var(--usage-tone)` — never hardcode thresholds.
3. **Settings & Compact parity**: any change to `Compact*`, `hardware.ts`,
   `usage.ts`, `format-*.ts`, or `SettingsView.vue` must be checked against
   native Slint (`src/compact/`, `src/settings/`, `ui/`) using the
   `vigil-ui-parity-branding` skill.

### 4. Local dev server & verification

1. **Working on `/settings` locally**: start both Vigil and Vite with matching
   control env vars:

```powershell
# Terminal 1 (repo root):
$env:VIGIL_CONTROL_PORT = "4501"; $env:VIGIL_CONTROL_TOKEN = "dev"
cargo run -- --foreground

# Terminal 2 (web/):
$env:VIGIL_CONTROL_PORT = "4501"; $env:VIGIL_CONTROL_TOKEN = "dev"
npm run dev   # http://localhost:8888/settings
```

2. **Build command choice**: use `npm run build-only` (never `npm run build`
   unless intentionally updating tracked `web/src/version.ts`, which `prebuild`
   rewrites and triggers Cargo's `build.rs` on every invocation).
3. **Run all dashboard checks from `web/`**:

```powershell
npm run type-check
npx vitest run --environment jsdom --root src/
npm run build-only
```

4. **E2E tests (`npm run test:e2e`)**: stop any running `npm run dev` on port
   8888 first — `playwright.config.ts` sets `reuseExistingServer: !CI`, which
   would reuse your live proxy instead of its discard port (`127.0.0.1:9`).
5. Update `docs/the-dashboard.md` and `web/BRANDING.md` in the same change
   (British spelling, no line numbers).
