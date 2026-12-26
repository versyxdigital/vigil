---
name: vigil-native-desktop
description: >-
  Use this skill when modifying Vigil's Windows desktop and software-rendered
  Slint UI layer: layouts and icons under ui/, compact monitor and HUD strip
  (src/compact/), Settings window (src/settings/), Win32 Slint shell and
  snapping (src/native/), tray and launcher (src/tray.rs, src/desktop.rs),
  shared frameless chrome (src/frame.rs), WebView2 dashboard window
  (src/window.rs, src/window_none.rs), favicon picking (src/ico.rs), or Windows
  executable resources in build.rs.
---

# Vigil Native Desktop (Slint, Tray, HUD & Win32)

Follow this checklist when working on Vigil's `native-desktop` layer. Read
[docs/ARCHITECTURE.md](../../../docs/ARCHITECTURE.md),
[docs/runtime-semantics.md](../../../docs/runtime-semantics.md), and
[web/BRANDING.md](../../../web/BRANDING.md) for the full module map, message
inventory, and visual tokens.

## Local Windows Dev Discipline

- Always run with `cargo run -- --foreground` from a terminal; a plain
  `cargo run` hands off to a detached tray copy that holds
  `Global\VigilCollector` and locks `target/debug/vigil.exe`. Quit any running
  tray copy before rebuilding or running startup tests.
- Set `$env:VIGIL_SKIP_WEB_BUILD = "1"` during Rust/`ui/` iterations (requires
  `web/dist/index.html` to exist); otherwise `build.rs` reruns `npm run
  build-only` whenever `ui/`, `ui/fonts/`, or `Cargo.toml` changes.

## Thread Ownership & Re-Entrancy Traps

1. **All Windows UI lives on one `"tray"` OS thread** (tray window, Compact/HUD
   Slint window, Settings Slint window, WebView2 window). Never call Win32 window
   APIs, Slint handles, or `wry::WebView` from Tokio tasks.
2. **Never block the tray thread waiting on Tokio** (`Tray::start` and
   `Tray::drop` synchronise from the runtime thread). Bridge Tokio -> Tray via
   `watch` / `std::sync::mpsc` + parameterless `PostMessageW(WM_APP + N)`
   (never pass raw heap pointers in `lparam` to a discoverable window class).
3. **Never hold a `RefCell` borrow across Win32, Slint, or WebView2 calls**:
   `CreateWindowExW`, `DestroyWindow`, `TrackPopupMenu`, `ShowWindow`,
   `evaluate_script`, and `WebViewBuilder::build` can synchronously re-enter
   `window_proc` or run nested message loops.
   - Clone `Rc`/data out of `STATE`, `OPEN`, or `WINDOW` before calling out.
   - Defer Slint button actions (open/minimise/close/menus) via `Ask`/`Request`
     and `PostMessageW(hwnd, WM_ASKED / WM_PAGE_ASKED / WM_CLOSE, ...)`.
   - Use `try_borrow_mut()` on paint and teardown paths (in `WM_PAINT`, still
     pair `BeginPaint`/`EndPaint` on contention to avoid a paint spin).

## Slint UI Rules (`ui/`, `src/compact/`, `src/settings/`, `src/native/`)

- **Single compilation root**: export every component, global, struct, and enum
  needed from Rust through `ui/vigil.slint`. Embed TTFs via `ui/common.slint`,
  icon outlines via `ui/icons.slint` (`Glyph`), and brand marks via
  `ui/logo.slint` — never external SVG/font files.
- **Pure callback invalidation**: Slint caches `pure callback` results until an
  argument changes. Pass a wrapping `int` revision token (`Charts.revision`,
  `Form.revision`, `Form.log-revision`, `Form.checks-edits`) whenever reading
  Rust `RefCell` state, and bump it after mutating state.
- **Model updates & zero-repaint invariant**:
  - Editable `for`-loop lists (`Form.checks`): keep one persistent
    `Rc<VecModel<T>>`, bind inputs one-way, mutate in `edited(...)`, and only
    call `set_vec(...)` when saved items actually differ (replacing `ModelRc`
    mid-typing destroys `TextInput` focus/caret).
  - Frequently changing lists (`disks`): diff in place via `set_row_data` when
    count matches; compare full equality on slower lists (`services`,
    `processes_*`) so identical ticks produce zero repaints (`!shown.paint()`).
- **HiDPI, sparklines, clock & cursor**:
  - Slint `length` values arrive in Rust callbacks as **logical** `f32` pixels.
    Scale physical-pixel rasterisation geometry (`spark.rs` / `Charts.render`,
    `Charts.scale`) consistently for 150%/200% DPI, and keep undecimated hover
    inspection (`Charts.cursor` / `Charts.inspect`) aligned with the 900-sample
    `HistoryStore` spans (`1m` / `5m` / `15m`) and `Load` / `Temps` modes.
  - Call `shell.keep_time()` after any Win32 event or callback that starts a
    Slint animation or timer.
  - Reset `Pointer` hover counts whenever hovered elements can disappear
    dynamically (tab switch, `set_vec`, conditional `if`, drawer collapse).
- **Layout constants & test coordinates**: keep `TitleBar`/`SettingsBar`
  `caption-until`, `compact/host.rs` sizing constants, and hardcoded logical
  coordinates in `compact/tests.rs` and `settings/tests.rs` aligned with `ui/`.
  Avoid `Key::End` in cross-platform Slint `TextInput` tests (macOS ignores it;
  use `Key::RightArrow`).

## Win32 Chrome, HUD, Tray & WebView2 Rules (`tray.rs`, `frame.rs`, `window.rs`, `native/`)

- **Frameless chrome & snapping (`frame.rs`, `native/shell.rs`, `native/snap.rs`)**:
  - Handle `WM_NCCALCSIZE`, `WM_GETMINMAXINFO`, and `WM_ERASEBKGND` before
    looking up thread-local window state (Windows fires them inside
    `CreateWindowExW`). Preserve the `IsZoomed` top overhang at window DPI.
  - In Slint `WM_NCHITTEST`, call `DefWindowProcW` first and only remap
    `HTCLIENT`. Unpack pointer/hit-test coords as signed 16-bit (`as u16 as i16`)
    for monitors left/above primary. Handle `WM_CAPTURECHANGED`/`WM_CANCELMODE`
    with `SetCapture`.
  - Use `DWMWA_EXTENDED_FRAME_BOUNDS` visible insets in `WM_MOVING` snapping
    (bypassed when holding `Shift` alone).
- **HUD strip**: preserve `WS_EX_TOOLWINDOW` (HUD-only taskbar/Alt+Tab hiding),
  continuous `60%–100%` layered opacity, click-through (`WS_EX_LAYERED |
  WS_EX_TRANSPARENT`) with the 80 ms `CLICK_THROUGH_BYPASS_TIMER` `Ctrl+Shift`
  override, and `window.json` persistence of `HudPrefs` and mode/drawer states.
- **Keyboard & clipboard**: preserve AltGr handling in `WM_CHAR`, `WM_KILLFOCUS`
  modifier release, `None` for `WM_SYSKEY*`, `compact/shortcuts.rs` bindings,
  and `GlobalSize`-bounded `CF_UNICODETEXT` reads.
- **Tray & compatibility (`tray.rs`, `desktop.rs`)**:
  - Keep `VigilCollectorTray` a top-level hidden window (not `HWND_MESSAGE`) so
    it receives `WM_ENDSESSION`, `TaskbarCreated`, `WM_POWERBROADCAST`
    (15 s wake-from-sleep alert grace), and `WM_SETTINGCHANGE`
    (`ImmersiveColorSet` live Auto theme flips).
  - Never rename `Global\VigilCollector`, `VigilCollectorTray`, or existing
    `WM_COMMAND` IDs without an explicit compatibility decision. Preserve
    `ShutDown` wait (`<= 4.5s`) and non-fatal `ICON_TIMER` retries.
- **WebView2 (`window.rs` ↔ `window_none.rs`)**:
  - Guard `WebViewBuilder::build` re-entrancy (`CREATING`), re-post `WM_QUIT` on
    `TaskCanceled` without falling back to the browser, drop `webview` before
    `DestroyWindow`, and keep `start_in_prefs()`, `Ask` IPC verbs,
    `vigil:window`/`vigil:theme`/`vigil:temp-unit` events, and
    `DARK_CANVAS`/`LIGHT_CANVAS` in sync with `web/`.
  - Mirror every `window.rs` public signature in `window_none.rs`, and keep
    platform-neutral modules (`ico.rs`, `native/{surface,bar,keys,snap}.rs`,
    `compact/{view,spark,shortcuts}.rs`, `settings/{form,log,view}.rs`) free of
    `windows_sys` imports.

## Branding & Cross-Surface Parity

- Follow [web/BRANDING.md](../../../web/BRANDING.md): flat graphite surfaces,
  always-dark window chrome in both themes, violet normal telemetry, inclusive
  `>=` checks against `snapshot.usage_thresholds` **and**
  `snapshot.temp_thresholds` (defaults: CPU 75/90 °C, GPU 80/92 °C, drive
  55/65 °C; `0` hidden), probe `latency_ms >= 800` Slow / `!ok` Offline, and
  British English copy matching `src/config.rs::validate()` and `web/`.
- When changing shared tokens, formatting, Settings fields, or compact cards,
  update `web/` in the same change (see `vigil-web-dashboard`).

## Verify & Render Previews

1. Render headless Slint PNG previews and visually inspect them via `read_file`
   when changing layout, typography, colours, HUD, or sparklines:

```powershell
pwsh -File .agents/skills/vigil-native-desktop/scripts/render-previews.ps1
```

2. Run Rust checks (plus MinGW checks when modifying Windows-only code and
   `x86_64-pc-windows-gnu` is installed):

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test

# Optional MinGW parity checks:
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
cargo clippy --all-targets --target x86_64-pc-windows-gnu --features window-on-mingw -- -D warnings
```

3. Update `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`,
   `docs/runtime-semantics.md`, `README.md`, and `web/BRANDING.md` in the same
   change (British spelling, `` ``name`` `` in Rust doc comments, no line
   numbers).
