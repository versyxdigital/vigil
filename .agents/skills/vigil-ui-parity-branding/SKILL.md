---
name: vigil-ui-parity-branding
description: >-
  Use this skill whenever changing visual tokens, colours, themes, typography,
  icons, metric formatting, utilisation thresholds, sparklines, compact cards,
  Settings forms, validation messages, or UI copy across Vigil's web dashboard
  and native Slint windows.
---

# Vigil Cross-Surface Parity & Branding

Vigil renders the same product across three surfaces — the browser dashboard,
the Windows WebView2 window (full & compact layouts), and the native Slint
windows (compact monitor & Settings). Use this skill to keep design tokens,
copy, metric formatting, thresholds, and behaviour in lockstep across `web/`,
`ui/`, `src/compact/`, and `src/settings/`.

Read [Parity Matrix & Design Tokens](./references/parity-matrix.md) whenever
touching shared visuals, formatting, or Settings behaviour.

## Procedure

### 1. Check all paired files before editing

Whenever you change one side of a mirrored feature, inspect and update its
counterpart in the same change:

| Surface area | Web (`web/`) | Native Slint (`ui/`, `src/`) |
|---|---|---|
| Colour tokens & theme | `web/BRANDING.md`, `web/src/assets/dark.scss`, `web/src/assets/_variables.scss`, `web/src/assets/main.scss` | `ui/common.slint` (`Theme`), `src/window.rs` (`DARK_CANVAS` / `LIGHT_CANVAS`) |
| Brand logo & icons | `web/logo.svg`, `web/public/favicon.ico`, `web/src/utilities/icons.ts` | `ui/logo.slint`, `ui/icons.slint` |
| Compact cards & sparklines | `web/src/components/compact/*`, `web/src/utilities/{hardware,format-size,format-rate,usage,color-map}.ts` | `src/compact/view.rs`, `src/compact/spark.rs`, `ui/compact.slint` |
| Service probes | `web/src/composables/useProbes.ts`, `ServiceStatus.vue`, `CompactServices.vue` | `src/compact/view.rs`, `src/compact/host.rs`, `ui/compact.slint` |
| Settings forms & validation | `web/src/views/SettingsView.vue`, `web/src/stores/control.ts`, `web/src/interfaces/Control.ts` | `src/settings/form.rs`, `src/settings/view.rs`, `src/settings/log.rs`, `ui/settings.slint`, `src/config.rs` |

### 2. Enforce branding, typography, and colour rules

1. **Palette discipline**: flat graphite surfaces and fine borders, dark
   graphite window chrome in both themes, violet (`#8B5CF6` / `#A78BFA`) for
   primary actions and normal telemetry, violet selection (`#282037`) reserved
   for selected controls.
2. **Utilisation thresholds**: normal = violet, warning = amber (`#EAB54F`),
   critical = red (`#F87171`). Comparisons are **inclusive** (`>= warning`,
   `>= critical`) using `snapshot.usage_thresholds` (defaults: 80/95 CPU,
   memory, disk; 85/95 GPU).
3. **Temperatures & probes**: temperatures use strict `>` (`> 70` critical,
   `> 50` warning, else healthy green `#34D399`; hidden at `0`). Probes use
   `latency_ms >= 800` for Slow and `!ok` for Offline.
4. **Typography**: Montserrat for UI text, Lato Light for prominent figures,
   IBM Plex Mono for technical labels and tabular numbers (`tabular-nums` /
   `.metric-num`). Keep hardware icons neutral.
5. **No Vigil Hub / Vigil Pro branding**: Vigil is strictly a lightweight
   system monitor. Remove any legacy references if encountered.

### 3. Enforce copy, spelling, and accessibility standards

1. **British English everywhere** in UI copy, validation errors, comments, and
   docs: *colour, behaviour, utilisation, minimised, maximised, cancelled,
   serialised, organisation, centre*.
2. **Validation & error tone**: plain, actionable sentences with a capital
   letter and full stop (matching `src/config.rs::validate()` and
   `src/supervisor.rs::sentence()`), kept identical between `SettingsView.vue`,
   `src/settings/form.rs`, and `src/config.rs`.
3. **Accessibility**:
   - Use semantic controls (`<button>` inside sortable `<th>` with `aria-sort`,
     `role="progressbar"` with `aria-valuenow/min/max`, `role="status"` /
     `role="alert"`, `:aria-invalid` on invalid form fields).
   - Keep `aria-hidden="true"` on decorative SVGs / scrolling chart axes.
   - Maintain visible `:focus-visible` outlines, keyboard reachability, and
     `prefers-reduced-motion` support.
   - Check contrast in **both** dark and light themes (especially light-mode
     primary buttons, warnings, and muted text).

### 4. Verify both sides visually and structurally

1. Run web type-check + Vitest + build (`web/`).
2. Run Rust tests with `VIGIL_PREVIEW_DIR` (see `vigil-slint-ui`) and visually
   compare dark/light/HiDPI previews against the web dashboard when changing
   shared components or tokens.
3. Update `web/BRANDING.md` and `docs/the-dashboard.md` / `docs/ARCHITECTURE.md`
   whenever design tokens or shared behaviours change.
