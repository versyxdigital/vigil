# Project Milestone Planning Overlay

Loaded on demand by `plan-roadmap-milestone` when scoping phases, mapping architecture layers, and defining phase vs milestone verification steps (and optionally consulted by `init-roadmap` Mode A when populating **Architecture Layers**). `plan-roadmap-milestone` keeps its approval gate, per-phase read-only review/fix/re-review loops, final holistic review, and prohibition on committing or pushing unless explicitly asked.

## Architecture Layer Mapping

| Target layer | Paths | Reference docs / companion skills |
|---|---|---|
| `collector-core` | `src/metrics/`, `src/server/`, `src/sampler.rs`, `src/snapshot.rs`, `src/history.rs`, `src/alerts.rs`, `src/supervisor.rs`, `src/config.rs`, `src/log.rs`, `src/updater.rs`, `src/diagnostics.rs`, `src/systemd.rs`, `src/main.rs`, `src/cli.rs`, `systemd/vigil.service` | `docs/ARCHITECTURE.md`, `docs/the-sampler.md`, `docs/runtime-semantics.md`, `docs/how-it-flows.md`, `.agents/skills/vigil-collector-core/SKILL.md` |
| `native-desktop` | `ui/`, `src/compact/`, `src/settings/`, `src/native/`, `src/tray.rs`, `src/desktop.rs`, `src/frame.rs`, `src/window.rs`, `src/window_none.rs`, `src/ico.rs`, `build.rs` | `docs/ARCHITECTURE.md`, `docs/runtime-semantics.md`, `docs/how-it-flows.md`, `web/BRANDING.md`, `.agents/skills/vigil-native-desktop/SKILL.md` |
| `web-dashboard` | `web/` (plus WebView2 IPC bridge in `src/window.rs`) | `docs/the-dashboard.md`, `web/README.md`, `web/BRANDING.md`, `.agents/skills/vigil-web-dashboard/SKILL.md` |

## Planning Constraints & Invariants

- **Runtime & abort safety:** Keep Vigil's single-threaded Tokio runtime (`current_thread`) free of blocking I/O, DNS, and `sysinfo` refreshes, and never hold `std::sync::Mutex` across `.await`. Release builds set `panic = "abort"`, so external inputs, settings files, sensors, and shared memory must never panic.
- **Cross-surface parity:** Propagate shared API fields, settings, threshold bands (`usage_thresholds` / `temp_thresholds`), alert controls, and branding updates across `collector-core`, `native-desktop`, and `web-dashboard` in the same milestone — including `web/vite.config.ts` dev proxy entries for new routes and `src/window.rs` ↔ `src/window_none.rs` public signature parity.
- **Backwards-compatible state & wire contracts:** Keep `settings.json` and `window.json` changes backwards-compatible with existing files (serde defaults, BOM stripping, read-only `peek_settings_off_thread()`, strict `Settings::validate()`), and preserve canonical wire/Prometheus units and schemas when adding presentation preferences.
- **Cross-platform builds & testability:** Keep `#[cfg(...)]` code warning-free on Linux, macOS, Windows MSVC, and MinGW (`x86_64-pc-windows-gnu`, both default and `--features window-on-mingw`), and isolate pure parsers behind `#[cfg(any(os, test))]` helpers so `cargo test` exercises them on every OS.
- **Same-phase doc & version hygiene:** Update matching docs per the ownership map in `.agents/skills/vigil-verify-release/references/ci-and-release-checklist.md` (and `ROADMAP.md` `[~]` status while in progress on `develop`) in the same phase; never cite line numbers in docs, never run `npm run build` (use `npm run build-only`), and do not manually bump the 7 CI-managed version files on `develop`.

## Verification Hooks

### Per-Phase Checks
- **Rust-only phase** (reusing existing `web/dist/index.html`): `pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -RustOnly`.
- **Web-only phase:** `pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -WebOnly`.
- **Multi-layer phase:** `pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1`.

### Milestone-End & Conditional QA Hooks
- **When `ui/`, `src/compact/`, or `src/settings/` change:** Run `pwsh -File .agents/skills/vigil-native-desktop/scripts/render-previews.ps1` (see `.agents/skills/vigil-native-desktop/SKILL.md`) and visually inspect the generated PNGs under `target/slint-previews/`.
- **When Windows-only code changes and `x86_64-pc-windows-gnu` is installed:** Run `cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings` and `cargo clippy --all-targets --target x86_64-pc-windows-gnu --features window-on-mingw -- -D warnings`.
- **When `web/` changes:** Run Playwright E2E (`npm run test:e2e` in `web/`, or `-E2e` on `verify-all.ps1`) after ensuring no dev server holds port `8888`.
- **Before final milestone sign-off:** Follow `.agents/skills/vigil-verify-release/SKILL.md` (`pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -E2e -Previews -Smoke`, ensuring no running tray copy of `vigil.exe` holds the single-instance mutex) plus `cargo check --locked`.
