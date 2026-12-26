# Project Release Overlay

Loaded on demand by `prepare-release`. `prepare-release` keeps its approval gate and **never** commits, tags, publishes, or pushes unless explicitly asked.

## Release Branch & Tag Policy

- **Release flow:** Commit verified changes and `ROADMAP.md` release updates on `develop`. Pushing `develop` triggers `.github/workflows/release-pr.yml` (`Prepare Release PR`), which runs `.github/scripts/bump_version.py` against `origin/main..HEAD` to update all 7 version-bearing files on `release/next` and open or update the `Release vX.Y.Z` PR into `main`. Merge `release/next` → `main` using a **merge commit** (never squash-merge, so `develop` stays an ancestor of `main`). Merging into `main` triggers `.github/workflows/release.yml` (`Release`), which builds `web/dist` once, compiles and smoke-tests native release binaries across Windows x64, Linux `x86_64`/`aarch64` (archives + `.deb` packages), and macOS `arm64`/`x86_64` (archives), generates unified `SHA256SUMS.txt` plus Scoop/Homebrew/WinGet manifests, tags `vX.Y.Z`, and atomically publishes the GitHub Release. Fast-forward `develop` back to `main` afterwards.
- **Tag format:** `vX.Y.Z` (created automatically by `.github/workflows/release.yml` upon publishing the GitHub Release; duplicate tag/release guard skips republishing when `vX.Y.Z` already exists).
- **Changelog file:** None checked in (`CHANGELOG.md` is not used); release notes are published in the `release/next` PR body (`.github/scripts/bump_version.py notes`) and the GitHub Release body (Quick Start header plus GitHub `generate-notes`).
- **Skip-CI / docs-only convention:** `[skip ci]` in commit subjects skips all `on: push` workflows (`CI`, `Prepare Release PR`, and `Release`) for docs-only or agent-tooling commits; fast-forward both `develop` and `main` if keeping them aligned with zero unreleased diff between `origin/main` and `develop`.

## Owned Version Files & Artefacts

- **CI-managed version-bearing files (do NOT manually bump on `develop`):** `.github/scripts/bump_version.py apply` updates all 7 files deterministically on `release/next`:
  1. `Cargo.toml` (`[package].version`)
  2. `Cargo.lock` (`vigil` package entry — verify `cargo check --locked` locally so `cargo build --locked --release` in `.github/workflows/release.yml` passes)
  3. `web/package.json` (`"version"`)
  4. `web/package-lock.json` (root and `packages[""]` `"version"`)
  5. `web/src/version.ts` (`APP_VERSION`)
  6. `docs/the-dashboard.md` (`app.version` table default and `npm run dev` fallback note)
  7. `web/README.md` (`VITE_APP_VERSION` default cell)
  - To override automatic SemVer detection without editing version files on `develop`, dispatch `.github/workflows/release-pr.yml` manually (`gh workflow run release-pr.yml --repo versyxdigital/vigil --ref develop -f bump=minor` or `-f version=X.Y.Z`).
- **Release-prep owned file on `develop`:** `ROADMAP.md` (`current release` header, verified `[x]` items with `vX.Y.Z` annotations, shipped milestone heading, and promoting the next open milestone to `*(Next Up)*`). Confirm `web/public/favicon.ico`, `ui/fonts/OFL.txt`, `ui/fonts/README.md`, and the "Made with Slint" badge in `README.md` remain accurate.
- **Release artefacts (built, verified & packaged by `.github/workflows/release.yml` across Windows, Linux, and macOS):**

| Build output | Published asset / package name |
|---|---|
| `release-dist/vigil.exe` (Windows x64 MSVC static CRT) | `vigil.exe` |
| `release-dist/vigil-vX.Y.Z-linux-x86_64.tar.gz` | `vigil-vX.Y.Z-linux-x86_64.tar.gz` |
| `release-dist/vigil-vX.Y.Z-linux-aarch64.tar.gz` | `vigil-vX.Y.Z-linux-aarch64.tar.gz` |
| `release-dist/vigil_X.Y.Z_amd64.deb` (bundles `systemd/vigil.service`) | `vigil_X.Y.Z_amd64.deb` |
| `release-dist/vigil_X.Y.Z_arm64.deb` (bundles `systemd/vigil.service`) | `vigil_X.Y.Z_arm64.deb` |
| `release-dist/vigil-vX.Y.Z-macos-arm64.tar.gz` | `vigil-vX.Y.Z-macos-arm64.tar.gz` |
| `release-dist/vigil-vX.Y.Z-macos-x86_64.tar.gz` | `vigil-vX.Y.Z-macos-x86_64.tar.gz` |
| `release-dist/SHA256SUMS.txt` | `SHA256SUMS.txt` (UTF-8 without BOM, LF; verified by `src/updater.rs` and `sha256sum -c`) |
| `release-dist/vigil.json` | `vigil.json` (Scoop manifest) |
| `release-dist/vigil.rb` | `vigil.rb` (Homebrew formula) |
| `release-dist/vigil-vX.Y.Z-winget.zip` | `vigil-vX.Y.Z-winget.zip` (WinGet schema `1.9.0` manifest bundle) |

## Required Release Notes Callouts

- Highlight Windows 10/11 x64 `vigil.exe` quick start, Linux (`x86_64`/`aarch64` `.tar.gz` & `.deb`) and macOS (`arm64`/`x86_64` `.tar.gz`) downloads, Scoop/WinGet/Homebrew packaging assets, and unified `SHA256SUMS.txt` verification, noting compatibility with Vigil's in-app Windows self-updater (`src/updater.rs` PE + SHA-256 verification).
- Surface any new or changed `settings.json` / `window.json` options, default behaviour changes, HTTP/WebSocket/Prometheus API changes, or backwards-compatibility notes prominently.
- Note any platform-specific behaviour or Linux/macOS headless parity updates clearly.

## Companion Release Hooks

### Pre-Push & Pre-Merge Checks
- **Before committing or pushing release-ready work to `develop`:** Follow `.agents/skills/vigil-verify-release/SKILL.md` (`pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -E2e -Previews -Smoke`, `cargo check --locked`, and the doc/cleanliness audit in `.agents/skills/vigil-verify-release/references/ci-and-release-checklist.md`).
- **Inspect release branch state, planned SemVer bump, and Actions PR permissions (read-only):** Run `pwsh -File .agents/skills/vigil-release-workflow/scripts/release-status.ps1` (add `-Fetch` only when refreshing remote refs is desired).

### Post-Prep & Post-Release Steps (Run Only When Explicitly Asked / After Release Publish)
- **To push `develop`, review/merge `release/next` → `main`, watch `.github/workflows/release.yml`, verify live assets, and sync `develop` back to `main`:** Follow `.agents/skills/vigil-release-workflow/SKILL.md` (and `.agents/skills/vigil-release-workflow/references/release-pipeline.md`).
- **After the GitHub Release is published on `versyxdigital/vigil`:** If updating the `versyx.digital/vigil` product landing page, studio portfolio entry, download links, and screenshots, follow named machine-global skill `vigil-site-sync` (when available).
