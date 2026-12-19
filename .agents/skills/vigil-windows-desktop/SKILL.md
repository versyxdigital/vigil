---
name: vigil-windows-desktop
description: >-
  Use this skill when modifying Windows-specific desktop infrastructure: the
  system tray and launcher (src/tray.rs), shared frameless window chrome
  (src/frame.rs), the WebView2 full dashboard window (src/window.rs,
  src/window_none.rs), the Win32 Slint window shell (src/native/shell.rs,
  clipboard.rs), favicon picking (src/ico.rs), or Windows executable resources
  in build.rs.
---

# Vigil Windows Desktop & Native Shell

Follow this runbook whenever changing Vigil's Windows desktop lifecycle, tray
integration, frameless window handling, or WebView2 bridge. All Windows UI
shares **one `"tray"` OS thread**, uses raw `windows-sys` without a windowing
framework, and must build cleanly on both MSVC and MinGW.

Read [Win32, Tray & WebView2 Reference](./references/win32-tray-and-webview2.md)
for exact message IDs, `RefCell` re-entrancy rules, `unsafe` boundaries, and
legacy compatibility constraints before editing.

## Procedure

### 1. Local Windows development discipline

1. Always run Vigil with `cargo run -- --foreground` when testing from a
   terminal. A plain `cargo run` launches a detached tray copy that keeps
   running, holds `Global\VigilCollector`, and locks `target/debug/vigil.exe`
   so the next build fails to link.
2. Quit any running Vigil tray copy before running tests that exercise startup
   or rebuilding the binary.
3. Use `$env:VIGIL_SKIP_WEB_BUILD = "1"` during Rust-only iterations (when
   `web/dist/index.html` already exists).

### 2. Preserve tray-thread ownership and lock-free bridges

1. **Every Win32 window lives on the `"tray"` thread**: the hidden tray window
   (`VigilCollectorTray`), the compact Slint window, Settings, and the WebView2
   full dashboard window. Never call Win32 window APIs, Slint components, or
   `wry::WebView` from the Tokio runtime thread.
2. **Never block the tray thread waiting on the Tokio runtime**: `Tray::start`
   blocks the runtime thread until the tray window is created, and `Tray::drop`
   joins the tray thread from the runtime thread. Blocking the tray thread on
   Tokio deadlocks startup or shutdown.
   - Tray → Tokio: send on the unbounded `Command` channel or spawn via
     `Feed::runtime()`.
   - Tokio → Tray: send data through a `watch` / `std::sync::mpsc` channel
     (or `Mutex`), then post a parameterless `WM_APP + N` wake-up message.
     Avoid passing raw heap pointers (`Box::into_raw`) in `lparam` to a
     discoverable window class.
3. **Never hold a `RefCell` borrow across Win32, Slint, or WebView2 calls**:
   `CreateWindowExW`, `DestroyWindow`, `TrackPopupMenu`, `ShowWindow`,
   `evaluate_script`, and `WebViewBuilder::build` can synchronously re-enter
   `window_proc` or run nested message loops. Clone `Rc`/fields out of `STATE`,
   `OPEN`, or `WINDOW` before calling Win32/Slint/WebView2, use
   `try_borrow_mut` on teardown paths, and defer UI-callback actions via
   `PostMessageW(hwnd, WM_ASKED / WM_PAGE_ASKED, ...)`.

### 3. Follow Win32 frameless, DPI, keyboard, and WebView2 invariants

1. **Frameless chrome (`frame.rs` + `native/shell.rs`)**:
   - Handle `WM_NCCALCSIZE`, `WM_GETMINMAXINFO`, and `WM_ERASEBKGND` *before*
     looking up thread-local window state (`shell::frame_message`) because
     Windows delivers them synchronously inside `CreateWindowExW`.
   - In `WM_NCCALCSIZE`, preserve the `IsZoomed` top overhang
     (`SM_CYSIZEFRAME + SM_CXPADDEDBORDER` at window DPI) so maximised
     frameless windows do not clip their title bar.
   - In `WM_NCHITTEST` (Slint windows), call `DefWindowProcW` **first** and
     only remap `HTCLIENT` (keeping native left/right/bottom resize borders).
   - Unpack mouse/hit-test coordinates as signed 16-bit (`as u16 as i16`) so
     monitors left of or above the primary display work.
   - Handle `WM_CAPTURECHANGED` / `WM_CANCELMODE` alongside `SetCapture` so
     revoked mouse capture cannot leave widgets stuck pressed.
2. **Keyboard & clipboard (`native/shell.rs`, `keys.rs`, `clipboard.rs`)**:
   - Preserve the AltGr release/re-press dance in `WM_CHAR`, `WM_KILLFOCUS`
     modifier release, and returning `None` for `WM_SYSKEY*` (keeping Alt+F4 /
     Alt+Space).
   - Bound all external clipboard reads by `GlobalSize` when scanning
     `CF_UNICODETEXT` — never assume an external process NUL-terminated the
     block.
3. **WebView2 window (`window.rs`)**:
   - Guard against re-entrancy while `WebViewBuilder::build` runs `wry`'s
     nested `wait_with_pump` loop (`CREATING` flag), and ensure `WM_QUIT`
     swallowed during build (`TaskCanceled` in `not_made`) re-posts
     `PostQuitMessage(0)` without falling back to the browser.
   - Drop `webview` **before** `DestroyWindow(hwnd)`, hide the WebView2 control
     while minimised (`show_page`), and keep `start_in_theme`, `Ask`, and
     `DARK_CANVAS`/`LIGHT_CANVAS` aligned with `web/src/stores/theme.ts`,
     `useWindowFrame.ts`, and `ui/common.slint`.
4. **Tray & sign-out (`tray.rs`)**:
   - Keep `VigilCollectorTray` a **top-level** hidden window (not
     `HWND_MESSAGE`) so it receives `WM_ENDSESSION` and `TaskbarCreated`.
   - Preserve `ChangeWindowMessageFilterEx` UIPI allowance, non-fatal icon
     retry (`ICON_TIMER`), `ending` guard, and `ShutDown` wait (`<= 4.5s`,
     signalled by `Tray::drop` before `thread.join()`).
   - Never rename `Global\VigilCollector`, `VigilCollectorTray`, or scriptable
     `WM_COMMAND` menu IDs (`1, 2, 5, 7, 8, 9, 10`) without an explicit
     compatibility decision.

### 4. Verify MSVC, MinGW parity, and docs

1. Check that any function added to `window.rs` also exists in
   `window_none.rs` and compiles cleanly when `window_none.rs` is selected
   (no dead-code warnings in `compact/` or `tray.rs`).
2. Keep platform-neutral modules (`ico.rs`, `native/{surface,bar,keys}.rs`)
   free of `windows_sys` imports so they compile and test on Linux and macOS.
3. Run:

```powershell
$env:VIGIL_SKIP_WEB_BUILD = "1"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

4. If `x86_64-pc-windows-gnu` and MinGW `gcc` are installed, also verify:

```powershell
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
cargo clippy --all-targets --target x86_64-pc-windows-gnu --features window-on-mingw -- -D warnings
```

5. Update `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`, and
   `docs/runtime-semantics.md` in the same change (British spelling, double
   backticks, no line numbers).
