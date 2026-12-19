# Slint Native UI Architecture & Traps

Reference details for the `vigil-slint-ui` skill.

## 1. Compilation & Software-Renderer Architecture

- `build.rs` invokes `slint_build::compile_with_config("ui/vigil.slint", ...)`
  with `EmbedResourcesKind::EmbedFiles` on **all** targets (not just Windows) so
  headless rendering tests run everywhere.
- `Cargo.toml` pulls `slint = "1.18"` with `default-features = false` and only
  `["std", "compat-1-2", "renderer-software"]` (zero winit, zero GPU stack).
  Linux `[dev-dependencies]` adds `fontique` with `fontconfig-dlopen` so
  `cargo test` needs no fontconfig headers.
- `src/native/surface.rs` installs `Headless` (`slint::platform::Platform`) once
  per thread (`thread_local! INSTALLED`). `Surface` wraps `SoftwareRenderer`
  with `RepaintBufferType::ReusedBuffer` (switching to `NewBuffer` on resize
  for one frame) and paints directly into `Pixel(u32)` (`0x00RRGGBB` =
  little-endian BGRX), blitted unconverted by `SetDIBitsToDevice` in
  `src/native/shell.rs`.
- `WindowAdapter::request_redraw` transitions `stale: Cell<bool>` `false -> true`
  and invokes `on_stale` once (`InvalidateRect`). When nothing is stale and the
  frame fits, `WM_PAINT` skips Slint layout/rendering and re-blits the cached
  bitmap.

## 2. Exported Modules & Globals (`ui/`)

| File | Exported to Rust (`ui/vigil.slint`) | Purpose |
|---|---|---|
| `ui/common.slint` | `Theme` | Embeds 7 TTFs (`Montserrat-500/600/700`, `IBMPlexMono-400/600/700`, `Lato-300`); defines `Theme`, `Type`, `Icon`, `Meter`, `Tile`, `PanelTitle`, `WindowButton`, `BarBack`. |
| `ui/logo.slint` | — (used by `BarBack`) | 15-polygon isometric V mark (`viewbox: 12,12,40,40`) in 4 violet shades. |
| `ui/icons.slint` | — (used by windows) | `Glyph { w, d }` paths from Font Awesome Free 7.2.0 (`h = 512`) + bespoke `gpu-card` (`w = 640`). |
| `ui/compact.slint` | `CompactWindow`, `Host`, `Charts`, `ReadingBand` (+ `DiskRow`, `ServiceRow`, `ProcessRow`) | Compact monitor window layout, sparkline callbacks, process sorting, collapsible services. |
| `ui/settings.slint` | `SettingsWindow`, `Form` (+ `Note`, `LogRow`, `Check`, `Verdict`, `ServerVerdict`) | 5-tab Settings window (`Server`, `Connections`, `Logs`, `Checks`, `About`), virtualised `LogView`, `Pointer` hover counters. |

## 3. Compact Window Contracts (`src/compact/`)

### Sparkline Series Indices (`compact/view.rs` ↔ `ui/compact.slint`)
| Index | Series | Scale |
|---|---|---|
| `-1` | None (hidden) | — |
| `0` | CPU usage (%) | `Scale::AtLeast(25.0)` (15% headroom) |
| `1` | Memory usage (%) | `Scale::Top(100.0)` (fixed 0–100) |
| `2` | Machine-wide Disk I/O (bytes/s) | `Scale::AtLeast(1 MiB/s)` |
| `3` | Network Sent / TX (bytes/s) | `Scale::AtLeast(64 KiB/s)` shared with RX |
| `4` | Network Received / RX (bytes/s) | `Scale::AtLeast(64 KiB/s)` shared with TX |
| `5` | GPU usage (%) | `Scale::AtLeast(25.0)` |
| `100 + n` | Disk card `n` throughput (bytes/s) | `Scale::AtLeast(1 MiB/s)` |

Adding a new series requires matching the numeric ID on both sides.

### History, Disks, Processes & Probes
- `History` retains `HISTORY = 60` points per series (updated even while
  minimised; non-finite values clamped to `0.0`). Per-disk histories are stored
  keyed by `mountpoint` in `shown_disks` order so hot-plugging another disk
  does not scramble existing curves.
- `shown_disks` filters out non-finite / `total <= 0`, `/dev/loop*`, and
  duplicate `device` entries. If empty, synthesises one card for `snapshot.disk`
  with `Series::DiskIo` (`2`).
- `process_rows` scales CPU by `cores.max(1)`, clamps bars to `2.0..=100.0`
  (with floor `most >= 1.0` for CPU/GPU, `>= 0.001` for memory), guards
  non-finite numbers, and hides GPU sort interactivity when `processes_by_gpu`
  is empty (`SortHeading.enabled`).
- Clicked service links pass through `link_to_open` (`config::is_web_address`,
  case-insensitive `http://` or `https://`) before calling
  `tray::open_external`.
- Initial size formula (`compact/host.rs`): `420×580` + `52` (GPU) + `61 ×
  (disk_cards.min(4) - 1)`, min `360×300`, no maximise box.

## 4. Settings Window Contracts (`src/settings/`)

- **Form diffing (`form.rs`)**:
  - `server`: compared against running `Status` (`address`, `port`), not
    `settings.json`, so CLI overrides appear accurately and untouched forms
    follow external tray changes.
  - `connections` and `checks`: compared against `saved: Settings`.
  - Only changed JSON keys are sent to `Panel::change()`.
- **Async jobs (`host.rs`)**:
  - `Work::Open` runs synchronously; `Work::Quit` leaves About busy;
    `Work::Change` and `Work::Server` spawn onto `Feed`'s Tokio `Handle`,
    returning `Finished` via `std::sync::mpsc` + `WM_FINISHED` (`wparam = 1`
    when Checks saved → triggers `compact::services_changed()`).
  - Success notes (`NOTE_OK = 1`) auto-clear after `NOTE_FOR = 4s` via
    `LOOK_TIMER` (1 s tick, paused while minimised); error notes
    (`NOTE_ERROR = 2`) persist until replaced or dismissed.
- **Virtualised log (`log.rs` + `LogView`)**:
  - Keeps `KEEP = 2000` lines in a `VecDeque`, pre-computes `level` (first 48
    chars), lazily wraps lines on UTF-8 char boundaries (`columns` chars,
    preferring a space in the second half), and instantiates only `in-view`
    rows (`columns = max(20, floor((width - 26px) / 6px))`, `in-view = max(1,
    floor((height - 12px) / 14px))`).
- **First open size**: `420×480` (min `360×320`), nudged `+40, +40` px from
  centre when no saved place exists.

## 5. Testing Traps & Coupling Checklist

- **Hardcoded test coordinates**: `compact/tests.rs` (`MEMORY_BAR_Y`,
  `PROCESS_ROWS_Y`, `*_HEADING`, `SECOND_ROW_BAR`) and `settings/tests.rs`
  (`PORT_FIELD`, `SAVE_SERVER`, `FILTER_FIELD`, `FOURTH_NAME`, etc.) click and
  sample specific logical coordinates. Update them whenever card/tab vertical
  spacing changes.
- **Zero-repaint invariant**: Headless tests assert `assert!(!shown.paint())`
  when re-feeding identical readings or logs. Avoid unconditional property
  bumps or fresh `ModelRc` allocations when nothing changed.
- **macOS `Key::End` portability**: Slint on macOS ignores `Key::End` for caret
  movement inside `TextInput`; use `Key::RightArrow` in cross-platform tests.
- **MinGW without `window-on-mingw`**: `compact::theme_changed` is only called
  from `window.rs` (not `window_none.rs`), so preserve `#[allow(dead_code)]`
  when touching cross-window theme sync hooks.
