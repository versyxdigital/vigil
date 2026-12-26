---
name: vigil-verify-release
description: >-
  Use this skill before completing a task, opening a PR, or cutting a release
  to run Vigil's full Rust and Vue CI checks (including Playwright E2E),
  optional headless Slint preview checks, release binary smoke test, and
  documentation consistency audit.
---

# Vigil Verification & Release Readiness

Use this runbook to verify that changes pass every CI gate, stay consistent
across documentation and surfaces, and leave the repository clean before
finishing a task or releasing.

Read [CI & Release Checklist](./references/ci-and-release-checklist.md) for the
full CI matrix, doc-ownership map, and release version checklist.

## Procedure

### 1. Run the verification suite

Use [scripts/verify-all.ps1](./scripts/verify-all.ps1) to execute Vigil's CI
checks cleanly from the repository root:

```powershell
# Standard check (Web type-check + Vitest + build-only, then Rust fmt + clippy + test):
pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1

# Rust-only fast check (when web/ was not modified):
pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -RustOnly

# Full pre-PR / pre-release check (+ Playwright E2E + Slint previews + release binary smoke test):
pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1 -E2e -Previews -Smoke
```

Optional extras when relevant:
- Add `-E2e` to run Playwright (`npm run test:e2e`) — ensure no separate
  `npm run dev` is listening on port `8888`.
- On Windows, confirm no running tray copy of `vigil.exe` is holding the
  single-instance mutex or locking binaries before running `-Smoke`.
- When modifying Windows-only code and MinGW (`x86_64-pc-windows-gnu`) is
  installed, also run:

```powershell
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
cargo clippy --all-targets --target x86_64-pc-windows-gnu --features window-on-mingw -- -D warnings
```

### 2. Audit documentation & conventions

Check every modified file and matching doc against Vigil's rules:

1. **Docs updated in the same change**: check the doc-ownership map in
   [references/ci-and-release-checklist.md](./references/ci-and-release-checklist.md)
   so `docs/*.md`, `README.md`, `web/README.md`, and `web/BRANDING.md` describe
   what the code does *now*.
2. **No line numbers in docs**: documentation must never cite line numbers.
3. **Comment & copy conventions**:
   - Plain British English in comments, docs, and UI text.
   - Code identifiers in Rust doc comments wrapped in double backticks
     (`` ``name`` ``).
   - Every new `unsafe` block has a clear `// SAFETY:` comment.
   - Zero leftover references to the removed "Vigil Hub" or "Vigil Pro".
4. **No unintended dirty files**:
   - Confirm `web/src/version.ts` was not dirtied by an accidental `npm run
     build` (unless bumping the release version).
   - Confirm no temporary PNG previews, test scratch files, or stray binaries
     are left untracked in the repository.

### 3. Release-only checks (before pushing to `develop` or cutting a release)

1. Do **not** bump versions manually unless intentionally overriding automatic
   SemVer detection: `.github/workflows/release-pr.yml` runs
   `.github/scripts/bump_version.py` on pushes to `develop` to update all 7
   version-bearing files (`Cargo.toml`, `Cargo.lock`, `web/package.json`,
   `web/package-lock.json`, `web/src/version.ts`, `docs/the-dashboard.md`,
   `web/README.md`) on `release/next`.
2. Verify `cargo check --locked` passes so `Release`'s
   `cargo build --locked --release` will not fail on lockfile drift.
3. Run `-Previews -Smoke -E2e` and verify the release binary's `/system`,
   `/network`, `/history`, `/events`, `/metrics`, `POST /worker`, `/`,
   fingerprinted `/assets/index-*.js`, and `/control/status` (`404`) responses.
4. Inspect `git status` and `git diff --stat` before committing; use the
   `vigil-release-workflow` skill to push `develop`, review/merge the
   `release/next` PR into `main`, and watch the multi-platform GitHub Release
   build.
