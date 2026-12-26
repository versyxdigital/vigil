---
name: vigil-release-workflow
description: >-
  Use this skill when preparing, shipping, monitoring, or troubleshooting a
  Vigil release via the automated GitHub Actions pipeline: pushing changes to
  develop, previewing SemVer bumps with bump_version.py, triggering manual
  version overrides, reviewing or merging the release/next PR into main,
  watching the multi-platform release build and GitHub Release publication, or
  syncing develop back to main afterwards.
---

# Vigil Automated Release Workflow

Use this runbook to ship Vigil releases cleanly through the
`develop` → `release/next` PR → `main` → GitHub Release (multi-platform
binaries, `.deb` packages, unified `SHA256SUMS.txt`, and Scoop/Homebrew/WinGet
manifests) pipeline.

Read [Release Pipeline Reference](./references/release-pipeline.md) for the
full workflow architecture, the 7 version-bearing files, GitHub permission
prerequisites, and failure troubleshooting.

## Prerequisites

- Run code and documentation verification first using the
  `vigil-verify-release` skill (`verify-all.ps1`).
- Keep active work on `develop`, never committing unreleased feature code
  directly to `main`.
- Do **not** manually bump `Cargo.toml` or `web/package.json` on `develop`
  unless you intentionally want to override automatic SemVer detection.

## Procedure

### 1. Inspect current release state and planned version

Run [scripts/release-status.ps1](./scripts/release-status.ps1) from the
repository root:

```powershell
pwsh -File .agents/skills/vigil-release-workflow/scripts/release-status.ps1 -Fetch
```

Confirm:
- Working tree is clean on `develop` (or review staged/unstaged changes).
- `bump_version.py plan` reports the expected `base_version`, `next_version`,
  and `bump_kind`.
- `can_approve_pull_request_reviews` is `true` (or repo secret
  `RELEASE_PR_TOKEN` is configured).

### 2. Commit and push changes to `develop`

Choose commit prefixes deliberately because `Prepare Release PR` inspects
`origin/main..HEAD` to compute the next semantic version when `bump=auto`:

- `fix:`, `polish:`, `chore:`, `ci:`, `docs:`, `refactor:` → **patch**
  (`X.Y.Z+1`)
- `feat:` or `feat(scope):` → **minor** (`X.Y+1.0`)
- `<type>!:` or a `BREAKING CHANGE:` / `BREAKING-CHANGE:` footer → **major**
  (`X+1.0.0`)

Push to `develop`:

```powershell
git push -u origin develop
```

This triggers two workflows in parallel:
1. **`CI`** ([.github/workflows/ci.yml](../../../.github/workflows/ci.yml)) —
   Vue dashboard checks (including Playwright E2E) + Rust `fmt`, `clippy`,
   `test`, packaging Python `unittest` suite, `build --release`, unified
   `smoke_test.py`, and Linux `.deb` / manifest verification across
   `ubuntu-latest`, `windows-latest`, and `macos-latest`.
2. **`Prepare Release PR`**
   ([.github/workflows/release-pr.yml](../../../.github/workflows/release-pr.yml))
   — updates all 7 version-bearing files on `release/next` and opens or updates
   the **`Release vX.Y.Z`** pull request into `main`.

### 3. Optional: override the planned bump or version

To force a `minor` / `major` bump or an exact version without editing commits
on `develop`, trigger `Prepare Release PR` manually:

```powershell
# Force a minor bump (e.g. 1.2.1 -> 1.3.0):
gh workflow run release-pr.yml --repo versyxdigital/vigil --ref develop -f bump=minor

# Or set an explicit SemVer version:
gh workflow run release-pr.yml --repo versyxdigital/vigil --ref develop -f version=2.0.0
```

### 4. Verify CI and merge the release PR into `main`

1. Confirm all 4 `CI` jobs (`dashboard`, `ubuntu-latest`, `macos-latest`,
   `windows-latest`) are green on the latest `develop` commit.
2. Inspect the open `Release vX.Y.Z` PR (`release/next` → `main`): confirm the
   version bump commit only modifies the 7 expected files and that the release
   summary matches the commits since `main`.
3. Merge using **Create a merge commit** (not squash-merge) so `develop`
   remains an ancestor of `main` and future `Prepare Release PR` runs compute
   exact incremental diffs without re-counting older commits.

### 5. Watch the multi-platform release build and verify the GitHub Release

Merging into `main` automatically triggers **`Release`**
([.github/workflows/release.yml](../../../.github/workflows/release.yml)):

```powershell
# Locate the newest Release run and watch it to completion:
$runId = gh run list --repo versyxdigital/vigil --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId'
gh run watch $runId --repo versyxdigital/vigil --exit-status
```

Once finished, verify the live GitHub Release and all 11 published assets
(`vigil.exe`, `vigil-v<version>-linux-x86_64.tar.gz`,
`vigil-v<version>-linux-aarch64.tar.gz`, `vigil-v<version>-macos-arm64.tar.gz`,
`vigil-v<version>-macos-x86_64.tar.gz`, `vigil_<version>_amd64.deb`,
`vigil_<version>_arm64.deb`, `SHA256SUMS.txt`, `vigil.json`, `vigil.rb`, and
`vigil-v<version>-winget.zip`):

```powershell
gh release view "v<version>" --repo versyxdigital/vigil --json tagName,name,isDraft,url,assets
gh release list --repo versyxdigital/vigil --limit 3
```

### 6. Sync `develop` back to `main` after release

Keep local and remote `develop` aligned with the released version so future
work starts cleanly from `vX.Y.Z`:

```powershell
git fetch origin --tags
git checkout main && git pull --ff-only origin main
git checkout develop && git merge --ff-only main
git push origin develop
```

Because `develop` now matches `main` with an identical tree, `Prepare Release
PR` cleanly skips (`has_changes=false`) without opening an empty PR.

## Post-release follow-up

- If the user also wants to update the `versyx.digital/vigil` product landing
  page and portfolio entry to the new version, use the machine-local
  `vigil-site-sync` skill (when available).
