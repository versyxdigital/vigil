# Vigil Release Pipeline Reference

Reference details for the `vigil-release-workflow` skill.

## 1. Workflow Architecture

| Workflow | File | Triggers | What it does |
|---|---|---|---|
| **CI** | `.github/workflows/ci.yml` | `push` (`main`, `develop`), `pull_request` | Runs `dashboard` (`ubuntu-24.04`, Node 22: `npm ci`, `type-check`, Vitest, `build-only`, Playwright E2E) and `build` matrix (`ubuntu-latest`, `windows-latest`, `macos-latest`: `cargo fmt --check`, `clippy --all-targets -- -D warnings`, `cargo test`, packaging Python `unittest` suite, `cargo build --release`, live `.github/scripts/smoke_test.py` on port `4599`, plus Linux `.deb` install/purge and Homebrew formula `ruby -c` checks). |
| **Prepare Release PR** | `.github/workflows/release-pr.yml` | `push` (`develop`), `workflow_dispatch` (`bump`, `version`) | Plans the next version via `.github/scripts/bump_version.py plan`, creates/reconciles `release/next` against `origin/main`, runs `bump_version.py apply`, commits `chore(release): prepare vX.Y.Z`, force-pushes `release/next`, and opens or updates a single PR `release/next` → `main`. |
| **Release** | `.github/workflows/release.yml` | `push` (`main`), `workflow_dispatch` | Runs three jobs: `prepare` (`ubuntu-latest`: parses/validates `Cargo.toml` version, checks published tag/release existence via REST, builds `web/dist` once), `build` (5-target parallel matrix on `windows-latest`, `ubuntu-24.04`, `ubuntu-24.04-arm`, `macos-15`, `macos-15-intel`: runs `cargo build --locked --release --target ...` with `VIGIL_SKIP_WEB_BUILD=1`, smoke-tests via `.github/scripts/smoke_test.py`, packages `vigil.exe`, reproducible `.tar.gz` archives, and `xz`-compressed `.deb` packages verified via live `dpkg -i` / `dpkg --purge`), and `publish` (`ubuntu-latest`: generates and verifies unified `SHA256SUMS.txt` via `sha256sum -c`, renders Scoop `vigil.json`, Homebrew `vigil.rb` verified with `ruby -c`, and `vigil-vX.Y.Z-winget.zip`, uploads combined artefact, removes stale drafts, creates a draft release with all 11 assets, and atomically publishes it as `Latest`). |

## 2. The 7 Version-Bearing Files (`bump_version.py`)

`.github/scripts/bump_version.py apply --version X.Y.Z` deterministically updates
all 7 files with single-match verification and preserves original line endings:

1. `Cargo.toml` — `[package].version` (feeds `build.rs`, `VITE_APP_VERSION`,
   Windows `VS_VERSIONINFO`, and `/control/status`)
2. `Cargo.lock` — `[[package]]` entry for `name = "vigil"` (required so
   `cargo build --locked --release` succeeds)
3. `web/package.json` — `"version"`
4. `web/package-lock.json` — root `"version"` and `packages[""].version`
5. `web/src/version.ts` — `export const APP_VERSION = "X.Y.Z";`
6. `docs/the-dashboard.md` — `app.version` table default and `npm run dev`
   fallback note
7. `web/README.md` — `VITE_APP_VERSION` default table cell

Never hardcode Vigil's current version into new files unless you also add a
matching pattern to `bump_version.py` and the conflict allow-list in
`.github/workflows/release-pr.yml`.

## 3. Branch & Merge Strategy

- **Use standard merge commits** when merging `Release vX.Y.Z` (`release/next`
  → `main`). Because `release/next` branches from `develop`, a merge commit
  makes `develop` an ancestor of `main`:
  - `origin/main..develop` contains only genuinely unreleased commits.
  - Fast-forwarding `develop` onto `main` after release (`git merge --ff-only
    main`) produces zero extra merge commits.
- **If a PR is squash-merged**, `origin/main` diverges from `develop`.
  `release-pr.yml` automatically merges `origin/main` into `release/next` and
  auto-resolves conflicts **only** on the 7 version-bearing files; any real
  code conflict fails the workflow so nothing is silently overwritten. To clean
  up after a squash merge, merge or rebase `origin/main` into `develop`.
- **Empty-change guard**: `bump_version.py plan` checks both commit count and
  `git diff --name-only origin/main HEAD`. Syncing `main` back into `develop`
  (identical tree) yields `has_changes=false` and skips PR creation cleanly.

## 4. GitHub Repository & Organisation Prerequisites

- `Prepare Release PR` needs permission to create/update pull requests:
  - **Option A (`GITHUB_TOKEN`)**: Enable **"Allow GitHub Actions to create and
    approve pull requests"** under **Workflow permissions** at both the
    organisation level (`https://github.com/organizations/versyxdigital/settings/actions`)
    and repository level (`https://github.com/versyxdigital/vigil/settings/actions`),
    remembering to click **Save** directly beneath the Workflow permissions
    section.
  - **Option B (`RELEASE_PR_TOKEN`)**: Store a fine-grained PAT scoped to
    `versyxdigital/vigil` with `Contents: Read and write` and
    `Pull requests: Read and write` as repo secret `RELEASE_PR_TOKEN`. Bonus:
    PRs opened with a PAT also trigger `on: pull_request` CI automatically
    (GitHub suppresses PR-triggered workflows for `GITHUB_TOKEN` to prevent
    recursion).

## 5. Troubleshooting Matrix

| Symptom | Cause | Fix |
|---|---|---|
| `GraphQL: GitHub Actions is not permitted to create or approve pull requests` | `can_approve_pull_request_reviews` is `false` on the repo or organisation, and `RELEASE_PR_TOKEN` is unset. | Enable the checkbox + click **Save** in org & repo Actions settings (or add `RELEASE_PR_TOKEN`), then re-run the failed workflow (`gh run rerun <id>`). |
| `ubuntu-latest` / `macos-latest` Clippy fails with `dead_code` on Windows-only code | Windows desktop code (tray, Slint host, diagnostics) was referenced without matching `#[cfg(any(windows, test))]` gates on non-Windows targets. | Gate Windows-only fields/methods/imports with `#[cfg(any(windows, test))]` (or `#[cfg(windows)]`) and add a cross-platform unit test when gated with `any(windows, test)`. |
| `release.yml` fails in `prepare` during REST tag check or in `publish` on stale drafts | Transient GitHub API error or interrupted prior draft release for `vX.Y.Z`. | `prepare` uses REST `releases/tags/<tag>` (404 on drafts, failing closed on 5xx/rate-limit) and every `upload-artifact@v4` step sets `overwrite: true`, so re-running the failed job cleans stale drafts and publishes cleanly. |
| `cargo build --locked --release` fails in `Release` | `Cargo.toml` changed without syncing `Cargo.lock`, or `bump_version.py` didn't update `Cargo.lock`. | Run `cargo check --locked` locally (or `cargo generate-lockfile` if dependencies changed) and commit updated `Cargo.lock`. |
| `Non-version merge conflict with main in '<file>'` in `Prepare Release PR` | Both `main` and `develop` edited the same non-version file. | Merge or rebase `origin/main` into `develop`, resolve conflicts manually, verify tests, and push `develop`. |
| `Release` succeeds but prints `Release vX.Y.Z Already Published` | Tag `vX.Y.Z` or published GitHub Release `vX.Y.Z` already exists on `origin`. | Intentional duplicate-release guard. Multi-platform binaries, `.deb` packages, checksums, and manifests are still built and uploaded as workflow artefacts. Push changes to `develop` (or bump `Cargo.toml`) to cut the next version. |
