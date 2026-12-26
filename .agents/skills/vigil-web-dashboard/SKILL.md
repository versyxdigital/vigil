---
name: vigil-web-dashboard
description: >-
  Use this skill when modifying Vigil's Vue 3 + TypeScript dashboard under web/
  (views, components, D3/SVG charts, Pinia stores, composables, utilities,
  SCSS styles, BRANDING.md, Vitest unit tests, or Playwright E2E tests).
---

# Vigil Web Dashboard

Follow this checklist when working on Vigil's `web-dashboard` layer under `web/`.
Read [docs/the-dashboard.md](../../../docs/the-dashboard.md) and
[web/BRANDING.md](../../../web/BRANDING.md) for the architecture, transport
state machine, layout rules, and canonical palette tokens.

## Chart & Rendering Performance Rules

1. **Shared 30 FPS clock (`web/src/utilities/frame-loop.ts`)**: never add a
   standalone `requestAnimationFrame` loop or redrawing `setInterval`. Use
   `frameLoop(element, draw)`, `onFrame(draw)`, or `tween(durationMs, step)`
   with `easeToward(from, to, elapsedMs)`, and stop/cancel them in
   `onUnmounted` (including any mount-time `requestAnimationFrame` handle).
2. **Direct D3 hover interactivity**: keep interactive chart crosshairs,
   flipping tooltips, and `avg · peak` readouts in direct D3 DOM manipulation
   without per-mousemove Vue reactivity overhead; honour `Space` pause/resume,
   `Load` / `Temps` mode, keyboard shortcuts (`L`, `T`, `I`, `Space`, `1`–`4`),
   and RFC 4180 CSV export.
3. **Avoid double-easing and expensive compositing**:
   - Do not combine JS `tween()` animation with a CSS `transition` on the same
     property.
   - Never add `backdrop-filter` to a container wrapping a live chart
     (`.panel-card` omits it deliberately).
   - Prefer tree-shakeable named imports from `d3` over `import * as d3`, and
     avoid `lodash` where plain JS suffices.

## Pinia Store, Transport & WebView2 IPC Traps

1. **Pinia `$patch` deep-merge trap**: object `$patch` retains keys absent from
   newer payloads. Explicitly overwrite optional/omitted fields
   (`usage_thresholds`, `temp_thresholds`, `processes`, `processes_by_cpu`,
   `processes_by_gpu`, `disks`, `uptime`) after `$patch`. Wrap non-reactive
   handles such as `WebSocket` in `markRaw()`.
2. **Defend `onmessage`, `attempt` guards & auth**: validate parsed JSON is a
   non-null object before `liveUpdate()`, keep `attempt` generation checks in
   every async step of `tryLive`/`readStatic`, and preserve `api_token`
   handling across HTTP (`/system`, `/network`, `/history`, `/events`,
   `/probes`, `/worker`) and WebSocket sessions.
3. **WebView2 IPC contracts**: never rename the `theme` or `tempUnit` store IDs,
   their `localStorage` persisted keys (`{ theme, active }` and `{ unit }`),
   `sessionStorage` keys (`vigil:themed`, `vigil:temp-unit-seeded`), `WindowAsk`
   strings, or `vigil:window`/`vigil:theme`/`vigil:temp-unit` events without
   updating `src/window.rs` in the same change. Keep `theme.set()` and
   `tempUnit.set()` IPC-free so native <-> web sync never echo-loops.
4. **Compact mode is WebView2-only**: `useCompactLayout` activates only when
   `framed && window.innerWidth < 900`. Never switch browser users to compact
   mode accidentally. Keep sparkline history in Pinia (`system.history`) so it
   survives layout switches.

## Icons, Branding, Thresholds & Parity

1. **Font Awesome SVG Core**: there is no `dom.watch()`. Never write raw
   `<i class="fa-...">` elements — render `<font-awesome-icon>` AND register
   the icon in `web/src/utilities/icons.ts` (mirroring bespoke icons such as
   `fa-gpu-card` in `ui/icons.slint`).
2. **Theming & threshold bands**:
   - Consume CSS custom properties from `web/src/assets/dark.scss` without
     duplicating `body[data-theme="dark"]` blocks in components.
   - Classify **both** utilisation (`usage_thresholds`) and temperatures
     (`temp_thresholds`, defaults: CPU 75/90 °C, GPU 80/92 °C, drive 55/65 °C;
     `0` hidden) with inclusive `>=` checks against snapshot thresholds — never
     hardcode thresholds.
   - Probes use `latency_ms >= 800` for Slow and `!ok` for Offline.
3. **Accessibility, copy & native parity**:
   - Use British English everywhere in UI copy, validation errors, comments,
     and docs (*colour, behaviour, utilisation, minimised, cancelled, centre*).
   - Keep semantic controls (`<button>` inside sortable `<th>` with `aria-sort`,
     `role="progressbar"`, `role="status"`/`role="alert"`, `:aria-invalid`,
     `aria-hidden="true"` on decorative SVGs), visible `:focus-visible`,
     `prefers-reduced-motion`, and WCAG AA contrast in both dark and light
     themes.
   - Mirror changes to compact cards, formatting utilities, `SettingsView.vue`,
     `IncidentTimeline`, or branding tokens in `ui/`, `src/compact/`, and
     `src/settings/` (see `vigil-native-desktop`).

## Testing Traps, Dev Proxy & Verification

1. **Vitest gotchas**:
   - Bare `setActivePinia(createPinia())` skips `main.ts` plugins (`store.http`,
     persistedstate); wire `system.http` or use `createTestingPinia`.
   - For module-level latches (`useWindowFrame`, `useCompactLayout`, `theme`),
     call `vi.resetModules()`, set/delete `window.ipc`, then dynamically
     `await import(...)`.
   - Stub and restore `ResizeObserver` in jsdom chart tests, always unmount
     wrappers so frame loops/intervals cannot leak, and restore
     `document.hidden = false` after fake-timer specs.
2. **Local `/settings` dev server**: start Vigil and Vite with matching control
   env vars (and add any new backend routes to `web/vite.config.ts` proxy):

```powershell
# Terminal 1 (repo root):
$env:VIGIL_CONTROL_PORT = "4501"; $env:VIGIL_CONTROL_TOKEN = "dev"
cargo run -- --foreground

# Terminal 2 (web/):
$env:VIGIL_CONTROL_PORT = "4501"; $env:VIGIL_CONTROL_TOKEN = "dev"
npm run dev   # http://localhost:8888/settings
```

3. **Build command choice**: always run `npm run build-only` — never `npm run
   build` unless intentionally bumping tracked `web/src/version.ts` (which
   `prebuild` rewrites and forces Cargo's `build.rs` to re-run).
4. **Run checks from `web/`**:

```powershell
npm run type-check
npx vitest run --environment jsdom --root src/
npm run build-only
```

5. **Playwright E2E (`npm run test:e2e`)**: stop any running `npm run dev` on
   port `8888` first so Playwright starts Vite against its discard target
   (`127.0.0.1:9`) instead of reusing your live proxy.
6. Update `docs/the-dashboard.md`, `web/README.md`, and `web/BRANDING.md` in
   the same change (British spelling, no line numbers).
