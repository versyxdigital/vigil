# Project Review Overlay

Loaded on demand by `review-changes` (and passed to read-only review subagents). `review-changes` remains strictly **read-only** and owns the verdict (`APPROVE | CHANGES REQUESTED`) and **Blockers / Warnings / Suggestions / Nits** rubric.

## Domain Review Lenses

Reference `AGENTS.md`, `docs/*.md`, and `web/BRANDING.md` rather than duplicating full guides; verify these high-signal invariants against touched code.

### `collector-core`
- **Runtime & panic safety:** No blocking work or `sysinfo` refreshes on the single-threaded Tokio runtime (`current_thread`), no `std::sync::Mutex` held across `.await`, no panicking `unwrap()` / unchecked indexing / unclamped or NaN `Duration::from_secs_f64` on external inputs, sensors, or shared memory, and every `unsafe` block carries a complete `// SAFETY:` comment.
- **Security & settings boundaries:** Public listener honours hot-reloadable `api_token` (keeping `GET /healthz` unauthenticated) and returns `404` on `/control` and `/control/{*rest}`; private listener stays bound to `127.0.0.1` behind `control::guard` with no CORS layer; logs and diagnostics redact `api_token`, webhook URLs, and auth headers; `peek_settings_off_thread()` never creates, migrates, or writes files; `Panel::change()` remains the single settings write path.
- **Sampler, hardware & wire contracts:** Cheapest refresh tier chosen, sleeping discrete laptop GPUs not woken, dedicated worker threads drop upgraded `Arc` before `sleep`, `PdhAddEnglishCounterW` used for Windows PDH counters, `Slot::try_reserve` CAS precedes `workers.claim`, and `HttpSystemView` / `WsSystemView` / `NetworkView` preserve zero-clone borrowing, `serialize_temp`, `GpuByProcess`, `usage_thresholds`, and `temp_thresholds`.

### `native-desktop`
- **Tray-thread ownership & re-entrancy:** All Win32, Slint, and WebView2 API calls stay on the single `"tray"` OS thread (never blocking on Tokio, never passing raw pointers in `PostMessageW` `lparam`), and no `RefCell` borrow is held across re-entrant Win32, Slint, or WebView2 calls.
- **Slint & Win32 invariants:** All Rust-facing Slint exports go through `ui/vigil.slint`; `pure callback` reads pass wrapping revision tokens; editable `for`-loop models preserve persistent `Rc<VecModel<T>>` and identical ticks preserve zero-repaint (`!shown.paint()`); HiDPI logical-to-physical scaling, signed 16-bit coordinate unpacking, pre-state `WM_NCCALCSIZE` / `WM_GETMINMAXINFO` handling, HUD-only `WS_EX_TOOLWINDOW`, `src/window.rs` ↔ `src/window_none.rs` public signature parity, and `windows_sys`-free platform-neutral modules remain intact.

### `web-dashboard`
- **Rendering & store safety:** Shared 30 FPS `frame-loop.ts` clock used (no standalone `requestAnimationFrame` / redraw `setInterval`, no double JS + CSS easing, no `backdrop-filter` wrapping live charts); direct D3 hover DOM manipulation without per-mousemove Vue reactivity; Pinia `$patch` explicitly overwrites omitted optional fields and wraps non-reactive handles in `markRaw()`; `onmessage` and `attempt` generation guards stay intact.
- **Contracts, accessibility & parity:** WebView2 IPC (`theme` & `tempUnit` store IDs, persisted keys, `WindowAsk`, `vigil:window` / `vigil:theme` / `vigil:temp-unit` events, echo-loop-free `theme.set()` & `tempUnit.set()`) stays synced with `src/window.rs`; `useCompactLayout` stays WebView2-only; Font Awesome icons use `<font-awesome-icon>` and are registered in `web/src/utilities/icons.ts`; utilisation and temperature bands use inclusive `>=` against snapshot thresholds; semantic controls, `:focus-visible`, `prefers-reduced-motion`, and British English copy match native surfaces.

### Cross-Surface & Docs Hygiene
- Matching docs updated in the same change without line numbers, British English throughout, `` ``name`` `` in Rust doc comments, zero `Vigil Hub` / `Vigil Pro` leftovers, and no stray `web/src/version.ts` churn, `dbg!`, `console.log`, `.only`, or untracked preview/test artefacts.

## Conditional Companion Skills

When the diff touches matching paths, also read and apply the companion skill's **read-only** inspection checklists only (never execute build, test, format, preview, or smoke scripts during review):

| When diff touches | Companion skill | Read-only focus |
|---|---|---|
| `src/metrics/**`, `src/server/**`, `src/sampler.rs`, `src/snapshot.rs`, `src/history.rs`, `src/alerts.rs`, `src/supervisor.rs`, `src/config.rs`, `src/log.rs`, `src/updater.rs`, `src/diagnostics.rs`, `src/systemd.rs`, `src/main.rs`, `src/cli.rs` | `.agents/skills/vigil-collector-core/SKILL.md` | Non-negotiable runtime/panic invariants, sampler tiering, platform/hardware safety, alert/updater/diagnostics redaction, settings read/write boundaries, and public/private HTTP/WS security guards. |
| `ui/**`, `src/compact/**`, `src/settings/**`, `src/native/**`, `src/tray.rs`, `src/desktop.rs`, `src/frame.rs`, `src/window.rs`, `src/window_none.rs`, `src/ico.rs`, `build.rs` | `.agents/skills/vigil-native-desktop/SKILL.md` | Tray-thread ownership, `RefCell` re-entrancy guards, Slint compilation/model/HiDPI rules, Win32 chrome/HUD/snapping/tray compatibility, `window.rs` ↔ `window_none.rs` parity, and branding parity. |
| `web/**` | `.agents/skills/vigil-web-dashboard/SKILL.md` | Shared frame-loop & D3 rules, Pinia `$patch` & WS transport guards, WebView2 IPC & compact-mode invariants, Font Awesome registration, inclusive threshold bands, a11y, and Vitest/Playwright hygiene. |
| `docs/**`, `README.md`, `ROADMAP.md`, `.github/**`, `Cargo.toml`, `systemd/**` | `.agents/skills/vigil-verify-release/SKILL.md` | Doc-ownership map, release version/asset alignment (including the "Made with Slint" badge in `README.md`), British English, double-backtick Rust doc conventions, and cleanliness checks in `.agents/skills/vigil-verify-release/references/ci-and-release-checklist.md`. |

## Domain Verification Gaps to Flag

Report these under **Verification Gaps** whenever relevant areas change (do not run them inside `review-changes`):

- **Headless Slint previews:** Whenever `ui/`, `src/compact/`, or `src/settings/` change, flag rendering and visually inspecting PNG previews via `pwsh -File .agents/skills/vigil-native-desktop/scripts/render-previews.ps1`.
- **Cross-OS & MinGW builds:** Whenever `#[cfg(...)]`, platform collectors, or Windows desktop files change, flag Linux/macOS CI compilation and MinGW `cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings` (both default and `--features window-on-mingw`).
- **Web dashboard checks & Playwright E2E:** Whenever `web/` changes, flag `npm run type-check`, `npx vitest run --environment jsdom --root src/`, `npm run build-only`, and `npm run test:e2e` (with port `8888` free).
- **Release binary smoke test & lockfile check:** Whenever HTTP/WS/control endpoints, `Cargo.toml`, `build.rs`, or release workflows change, flag `cargo check --locked` and `pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -Smoke` (confirming no tray copy of `vigil.exe` holds the single-instance mutex).
- **Live desktop & hardware validation:** Whenever hardware collectors, HUD overlay, tray flyout, HiDPI rendering, or wake-from-sleep/power handling change, flag interactive Windows verification (`cargo run -- --foreground`) across DPI scales, multi-monitor snapping, click-through HUD, and laptop discrete-GPU sleep behaviour.
