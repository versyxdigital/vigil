# Win32, Tray, Frame & WebView2 Reference

Reference details for the `vigil-windows-desktop` skill.

## 1. Windows Process Modes (`src/tray.rs`)

`tray::mode(args.foreground)` runs before `Instance::claim()`, `load_settings()`,
or `log::init()`:
- `VIGIL_TRAY_CHILD=1` → `Mode::Tray` (background tray process).
- `--foreground`, `in_session_zero()` (`ProcessIdToSessionId == 0`, e.g.
  `SYSTEM` scheduled task / service), or `!stdout_is_console()` (redirected to
  file/pipe) → `Mode::Foreground`.
- Otherwise → `Mode::Launcher`:
  - `double_clicked = GetConsoleProcessList([0; 2], 2) == 1`; hides console
    immediately if true.
  - Probes `Global\VigilCollector` (`OpenMutexW`; `ERROR_ACCESS_DENIED` also
    means already running under another account such as `SYSTEM`). If running
    and double-clicked, posts `WM_OPEN_DASHBOARD` to `VigilCollectorTray` and
    exits `0`; otherwise reports `already_running_message()` (MessageBox if
    double-clicked) and exits `1`.
  - Spawns self detached (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`) with
    `VIGIL_TRAY_CHILD=1`, `VIGIL_FORCE_COLOR=1` (if launcher console had
    colour), and `VIGIL_FIND_FREE_PORT=1` (if double-clicked). Drains child
    `stderr` on its own thread and relays `stdout` until exact line
    `"vigil:listening"`.

Every non-launcher copy claims `Global\VigilCollector` (`CreateMutexW`) before
reading settings or opening `app.log` so a duplicate copy cannot truncate the
running instance's log.

## 2. Custom Window Message & Timer Inventory

| Window / Module | Message / Timer | Direction & Payload |
|---|---|---|
| `VigilCollectorTray` (`tray.rs`) | `WM_TRAY` (`WM_APP + 1`) | Shell → Tray icon callback (left double-click, right-click menu) |
| `VigilCollectorTray` (`tray.rs`) | `WM_OPEN_DASHBOARD` (`WM_APP + 2`) | Second launcher → Tray (open compact window) |
| `VigilCollectorTray` (`tray.rs`) | `WM_SERVER_CHANGED` (`WM_APP + 3`) | Runtime status forwarder → Tray (update URL/tooltip/title; avoid raw pointer in `lparam`) |
| `VigilCollectorTray` (`tray.rs`) | `WM_COMMAND` (IDs `1, 2, 5, 7, 8, 9, 10`) | Popup menu & external scripts (1 Restart, 2 Quit, 5 Open Vigil, 7 Browser, 8 Settings, 9 Stop/Start serving, 10 Full dashboard) |
| `VigilCollectorTray` (`tray.rs`) | `ICON_TIMER` (`1`, 5 000 ms) | Retries `Shell_NotifyIconW` when Explorer isn't ready |
| `VigilWindow` (`window.rs`) | `WM_PAGE_ASKED` (`WM_APP + 1`), `WM_PAGE_THEME` (`WM_APP + 2`) | Deferred self-post from `window.ipc` handler |
| Compact (`compact/host.rs`) | `WM_READINGS` (`WM_APP + 1`), `WM_SERVICES` (`WM_APP + 2`), `WM_ASKED` (`WM_APP + 3`) | Runtime forwarder / probe task / deferred Slint button action |
| Settings (`settings/host.rs`) | `WM_ASKED` (`WM_APP + 1`), `WM_FINISHED` (`WM_APP + 2`) | Deferred Slint action (`VecDeque`) / completed `Panel` task (`wparam = checks_changed`) |
| `Shell` (`native/shell.rs`) | `FRAME_TIMER` (`1`); host timers start at `FIRST_OWN_TIMER` (`2`) | Slint animation / timer tick (`16 ms` animating, else `10..=60_000 ms`) |

## 3. Thread-Local State & Re-Entrancy Rules

- `tray::run()` sets **thread-local** Per-Monitor V2 DPI awareness
  (`SetThreadDpiAwarenessContext`) and STA COM (`CoInitializeEx(...,
  COINIT_APARTMENTTHREADED)`). Pair with `CoUninitialize()` on exit.
- Thread-locals on the `"tray"` thread: `STATE` (`tray.rs`), `OPEN`
  (`compact/host.rs`, `settings/host.rs`), `WINDOW` + `CREATING` (`window.rs`),
  `INSTALLED` + `NEWEST` (`native/surface.rs`).
- **Golden rule**: release every `RefCell` borrow before invoking any Win32,
  Slint, or WebView2 function.
  - `window.rs` uses `CREATING: Cell<bool>` while `WebViewBuilder::build` runs
    `wry`'s nested pump, and `WINDOW.try_borrow()` / `WINDOW.try_borrow_mut()`
    so a `WM_ENDSESSION` arriving inside `evaluate_script` never panics.
  - `native/shell.rs` uses `self.frame.try_borrow_mut()` in `WM_PAINT` and
    still calls `BeginPaint`/`EndPaint` on borrow contention to avoid an
    infinite `WM_PAINT` spin.

## 4. Cross-Layer WebView2 ↔ Vue Contracts (`src/window.rs`)

- **Initial theme (`start_in_theme`)**: WebView2 runs an init script before any
  page script, gated by `sessionStorage['vigil:themed']`, that writes
  `localStorage['theme'] = JSON.stringify({ theme, active })`. Any change to
  Pinia's `theme` store ID, `persist.pick`, or `"dark"`/`"light"` strings in
  `web/src/stores/theme.ts` **must** update `start_in_theme()` and its test.
- **IPC words (`window.ipc.postMessage`)**: `state`, `minimize`, `maximize`,
  `close`, `drag`, `resize:top`, `resize:top-left`, `resize:top-right`,
  `settings`, `theme:dark`, `theme:light`.
- **Outbound events (`evaluate_script`)**:
  - `vigil:window` (`detail: { maximized }`) on `state` and `WM_SIZE`.
  - `vigil:theme` (`detail: "dark" | "light"`) when changed from native compact
    window (Vue calls `theme.set()`, NOT `toggle()`, preventing echo loops).
- **Canvas colours**: `DARK_CANVAS` (`#101014`) and `LIGHT_CANVAS` (`#f2f2f4`)
  must match `web/src/assets/dark.scss` and `ui/common.slint::Theme.page`.
- **Fallback chain (each warns once per run)**:
  - Open Vigil → `compact::show` → `window::show` → `open_browser`
  - Full dashboard → `window::show` → `open_browser` (no-op if server stopped)
  - Settings → `settings::show` → `open_external(settings.json)`

## 5. Build Resources & MinGW Gating (`Cargo.toml`, `build.rs`, `main.rs`)

- `window.rs` compiles on `all(windows, any(target_env = "msvc", feature =
  "window-on-mingw"))`; otherwise `window_none.rs` stands in so MinGW stays a
  single self-contained `.exe` without `WebView2Loader.dll`.
- `build.rs` writes `RT_ICON`/`RT_GROUP_ICON` (from `web/public/favicon.ico`)
  and `RT_VERSION` (`VS_VERSIONINFO`, honouring `SOURCE_DATE_EPOCH`) directly
  into a `.res` file: linked verbatim by MSVC, converted to `.o` via `windres`
  on MinGW.
- `.cargo/config.toml` sets `+crt-static` on `x86_64-pc-windows-msvc` and
  `aarch64-pc-windows-msvc` so `vigil.exe` needs no VC++ Redistributable.
