# CI, Documentation Sync & Release Checklist

Reference details for the `vigil-verify-release` skill.

## 1. GitHub Actions CI Matrix (`.github/workflows/ci.yml`)

1. **`dashboard` job (`ubuntu-24.04`, Node 22, cwd `web/`)**:
   - `npm ci --no-audit --no-fund`
   - `npm run type-check` (`vue-tsc --noEmit -p tsconfig.vitest.json --composite false`)
   - `npx vitest run --environment jsdom --root src/`
   - `npm run build-only` (`vite build`)
   - Cached Playwright Chromium setup + `npm run test:e2e` (`web/e2e/dashboard.spec.ts`)
2. **`build` job (`ubuntu-latest`, `windows-latest`, `macos-latest`, stable Rust + Node 22)**:
   - `cargo fmt --check`
   - `cargo clippy --all-targets -- -D warnings`
   - `cargo test`
   - Packaging script tests: `python3`/`python` `-B -m unittest discover -s .github/scripts -p "test_*.py" -v`
   - `cargo build --release`
   - **Smoke test**: invokes `.github/scripts/smoke_test.py --binary <bin> --port 4599 --expected-version <ver>` (which launches `vigil --foreground --address 127.0.0.1 --port 4599`) and asserts:
     - `vigil --version` matches `vigil <version>`.
     - `GET /healthz` returns HTTP 200 with `{"status":"ok"}`.
     - `GET /system` contains `cpu`, `gpu`, `mem`, `disk`, `disks`, `disk_io`, `network`, `user`, `platform`, `processes`, `processes_metric`, `processes_by_cpu`, `usage_thresholds`, `temp_thresholds`, `mem.total > 0`, `cpu.name`, `mem.type`/`manufacturer`, `disk.total > 0`, non-empty `disks`, non-empty `processes`, non-empty `platform.distro`.
     - `GET /network` returns non-empty `interfaces`, `GET /history?points=10` returns `points`, `GET /events` returns `events`, and `GET /metrics` contains `vigil_cpu_usage_percent`.
     - `POST /worker` returns `id` and `url` starting with `ws://`.
     - `GET /` contains `<div id="app">` and its `/assets/index-*.js` asset returns HTTP 200.
     - `GET /control/status` on the public listener returns **404**.
   - **Linux `.deb` & manifest check (`ubuntu-latest`)**: builds a `.tar.gz` archive and `xz`-compressed `.deb` with dynamic `libc6 (>= ...)` detection, runs live `sudo dpkg -i` / `/usr/bin/vigil --version` / `id vigil` / systemd unit checks / `sudo dpkg --purge vigil`, verifies `SHA256SUMS.txt` via `sha256sum -c`, and syntax-checks rendered `vigil.rb` with `ruby -c`.

## 2. Documentation Ownership Map

Update the corresponding docs in the same commit as code changes:

| Changed code area | Docs to review & update |
|---|---|
| `src/metrics/*`, `src/sampler.rs`, `src/snapshot.rs`, `src/history.rs` | `docs/the-sampler.md`, `docs/ARCHITECTURE.md`, `README.md` (API & Platform notes) |
| `src/main.rs`, `src/supervisor.rs`, `src/server/*`, `src/config.rs`, `src/log.rs`, `src/alerts.rs`, `src/updater.rs`, `src/diagnostics.rs`, `src/systemd.rs` | `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`, `docs/runtime-semantics.md`, `README.md` (Configuration, HTTP/WS API) |
| `src/tray.rs`, `src/desktop.rs`, `src/frame.rs`, `src/window.rs`, `src/native/*`, `src/compact/*`, `src/settings/*`, `ui/*` | `docs/ARCHITECTURE.md` (Window / Compact / Settings sections), `docs/how-it-flows.md`, `docs/runtime-semantics.md`, `README.md` (System tray / Vigil window), `web/BRANDING.md` |
| `web/src/*`, `web/e2e/*`, `web/vite.config.ts` | `docs/the-dashboard.md`, `web/README.md`, `web/BRANDING.md` |
| `build.rs`, `Cargo.toml`, `LICENSE`, `.github/workflows/*.yml`, `.github/scripts/*`, `packaging/*`, `systemd/*` | `README.md` (Installing / Building / Development / Running), `docs/ARCHITECTURE.md`, `packaging/README.md` |
| Roadmap milestones & core invariants | `ROADMAP.md` (item checkboxes & release versions) and matching `.agents/skills/vigil-*/SKILL.md` if an invariant or trap changed |

## 3. Release Version & Asset Alignment

Automated by `.github/scripts/bump_version.py` via `.github/workflows/release-pr.yml`
(see the `vigil-release-workflow` skill for the full `develop` → `release/next`
→ `main` → GitHub Release runbook):

- `Cargo.toml` (`[package].version`) + `Cargo.lock` (`vigil` package entry) — feeds `build.rs` (`VITE_APP_VERSION` and Windows `VS_VERSIONINFO`), `/control/status`'s `version`, and `cargo build --locked --release`.
- `web/package.json` + `web/package-lock.json` + `web/src/version.ts` — fallback version under `npm run dev`.
- `docs/the-dashboard.md` + `web/README.md` — documented fallback version examples kept in sync by `bump_version.py`.
- `web/public/favicon.ico` — embedded by `build.rs` as the Windows `.exe` icon and parsed by `src/ico.rs` for the tray/window icons.
- `ui/fonts/` — keep `ui/fonts/OFL.txt` and `ui/fonts/README.md` accurate if embedded TTF files change.
- `README.md` — preserve the "Made with Slint" badge required by Slint's royalty-free licence.

## 4. Cleanliness Checks

- Run `git status` to ensure no stray `target/slint-previews`, `vigil-webview2-test-*`, `web/dist` (gitignored), or unintended `web/src/version.ts` diffs exist.
- Check for accidental `Vigil Hub` / `Vigil Pro` terms, `dbg!`, `console.log` noise in Vue components, or `.only` in Vitest/Playwright specs.
