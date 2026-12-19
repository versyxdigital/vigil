---
name: vigil-slint-ui
description: >-
  Use this skill when creating, modifying, debugging, or visually testing
  Vigil's native Slint layouts and Rust controllers under ui/, src/compact/,
  src/settings/, or src/native/surface.rs, bar.rs, keys.rs, clipboard.rs.
---

# Vigil Slint Native UI

Follow this runbook when editing Vigil's software-rendered Windows compact
dashboard and Settings window. Both compile from a single root
(`ui/vigil.slint`) with no winit or GPU backend and render headlessly on every
OS inside `cargo test`.

Read [Slint Architecture & Traps](./references/slint-architecture-and-traps.md)
before changing layouts, callbacks, models, sparklines, or tests.

## Procedure

### 1. Keep builds fast and exports wired cleanly

1. Always set `VIGIL_SKIP_WEB_BUILD=1` when iterating on `ui/` or Rust UI code
   (requires `web/dist/index.html` to exist). Without it, `build.rs` reruns
   `npm run build-only` whenever any file under `ui/` or `ui/fonts/` changes.
2. Export every component, global, struct, or enum needed from Rust through
   `ui/vigil.slint` — it is the sole entry point compiled by `build.rs` into
   `src/native::ui`.
3. Never add raw SVG image files or external font loads to `ui/`: embed TTF
   faces via `ui/common.slint`, icon outlines via `ui/icons.slint` (`Glyph`),
   and brand faces via `ui/logo.slint`.

### 2. Follow Slint reactivity, model, and HiDPI rules

1. **Pure callback invalidation**: Slint caches `pure callback` results until an
   argument changes. Always pass a monotonic wrapping `int` revision token
   (`Charts.revision`, `Form.revision`, `Form.log-revision`,
   `Form.checks-edits`) whenever the callback reads Rust-owned `RefCell` state,
   and bump that token after mutating Rust state.
2. **Choose the right model update strategy**:
   - **Editable lists inside `for` loops** (`Form.checks`): bind a persistent
     `Rc<VecModel<T>>` once, bind inputs one-way (`text: item.field`), mutate
     row fields inside `edited(...)`, and only call `set_vec(...)` when the
     saved list actually differs — replacing `ModelRc` mid-typing destroys the
     `TextInput` and drops focus/caret.
   - **Frequently updated cards** (`disks`): diff in place via `set_row_data`
     when row count matches (`compact/view.rs::show_rows`); rebuild `ModelRc`
     only when count changes.
   - **Infrequently changing lists** (`services`, `processes_*`): compare full
     equality before replacing (`compact/view.rs::changed`) so idle ticks cause
     zero repaints.
3. **HiDPI scaling consistency**: Slint `length` properties arrive in Rust
   callbacks as **logical** pixels (`f32`). Whenever rasterising a physical-pixel
   bitmap (such as `spark::tint` scaled by `Charts.scale`), scale internal
   geometry constants (such as `PAD`) by `scale` as well so strokes and fills
   align at 150% and 200% DPI.
4. **Drive Slint's clock and OS cursor explicitly**:
   - After any Win32 event or callback that starts a Slint `animate` block or
     timer (cursor blink, `Toggle` slide), call `open.shell.keep_time()`.
   - Because Slint custom platforms have no cursor hook, track hover counts in
     a Slint global (`Pointer`) and reset both text and link counts whenever
     hovered elements can be removed dynamically (`set_vec`, `remove-check`,
     tab switches, conditional `if` toggles).

### 3. Protect tray-thread re-entrancy and cross-surface parity

1. Never touch Slint handles from Tokio tasks. Bridge async readings, probes,
   and `Panel` jobs via `watch` / `std::sync::mpsc` + `PostMessageW(WM_APP + N)`.
2. Never minimise, close, or open windows synchronously inside a Slint button
   callback (it executes mid-pointer-dispatch while `Shell` holds state). Queue
   an `Ask` / `Request` and post `WM_ASKED` / `WM_CLOSE` to the window.
3. Keep `TitleBar` / `SettingsBar` `caption-until` accurate (`native/bar.rs`
   relies on it to separate `HTCAPTION` drag area from `HTCLIENT` buttons).
4. Whenever changing card heights, padding, tab geometry, or control positions,
   update mirrored sizing constants in `src/compact/host.rs` (`DEFAULT_SIZE`,
   `GPU_CARD_HEIGHT`, `DISK_CARD_HEIGHT`) and hit/pixel test coordinates in
   `src/compact/tests.rs` and `src/settings/tests.rs`.
5. Keep wording, units, thresholds, icons, sparklines, and palette tokens in
   lockstep with `web/` and `web/BRANDING.md` (see the
   `vigil-ui-parity-branding` skill).

### 4. Render visual previews and verify

1. Avoid `Key::End` in cross-platform Slint `TextInput` tests (Slint ignores
   `End` for cursor movement on macOS targets; use `Key::RightArrow`).
2. Run headless tests and save rendered PNG previews with
   [scripts/render-previews.ps1](./scripts/render-previews.ps1) (or set
   `VIGIL_PREVIEW_DIR` to an existing directory):

```powershell
pwsh -File .agents/skills/vigil-slint-ui/scripts/render-previews.ps1
```

3. Visually inspect the generated PNGs (dark, light, 150%/200% DPI, narrow/wide,
   all Settings tabs) via `read_file` when changing layout, typography, colours,
   or sparklines.
4. Finish with:

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

5. Update `docs/ARCHITECTURE.md` (Compact window / Settings window sections)
   and `web/BRANDING.md` if behaviour or tokens changed (British spelling,
   double backticks, no line numbers).
