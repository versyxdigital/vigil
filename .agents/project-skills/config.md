# Project Skills Configuration

Shared repository settings for `.agents/project-skills/` read by `init-roadmap`, `plan-roadmap-milestone`, `review-changes`, and `prepare-release`. `ROADMAP.md` uses the default repository-root path.

## Branch & Git Conventions

- **Default branch:** `develop` (land active feature, fix, and roadmap work here; never commit unreleased feature code directly to `main`).
- **Release branch:** `main` (updated from `develop` via the automated `release/next` → `main` PR using a **merge commit**, never squash-merge; fast-forward `develop` back to `main` after release).
- **Commit convention:** Conventional Commits parsed by `.github/scripts/bump_version.py` on `origin/main..HEAD` (`feat:` / `feat(scope):` → minor; `fix:`, `polish:`, `chore:`, `ci:`, `docs:`, `refactor:` → patch; `feat!:` / `fix!:` or a `BREAKING CHANGE:` / `BREAKING-CHANGE:` footer → major). Use `[skip ci]` only for docs-only or agent-tooling commits when CI does not need to run.

## Canonical Verification Commands

```text
# Rust (repo root; set VIGIL_SKIP_WEB_BUILD=1 when web/ is untouched and web/dist/index.html exists)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo check --locked

# Vue dashboard (from web/, Node.js >= 20.19; stop any dev server on :8888 before test:e2e)
npm ci --no-audit --no-fund
npm run type-check
npx vitest run --environment jsdom --root src/
npm run build-only
npm run test:e2e

# Combined local runner (repo root; supports -RustOnly, -WebOnly, -E2e, -Previews, -Smoke)
pwsh -File .agents/skills/vigil-verify-release/scripts/verify-all.ps1
```

- Always use `npm run build-only` (not `npm run build`, which rewrites tracked `web/src/version.ts` via `prebuild`).
- On Windows, run interactive dev binaries with `cargo run -- --foreground` (plain `cargo run` hands off to a detached tray copy holding `Global\VigilCollector` and locking `target/debug/vigil.exe`).

## Repository Conventions

- **Primary agent & contributor docs:** `AGENTS.md`, `README.md`, `ROADMAP.md`, `docs/ARCHITECTURE.md`, `docs/how-it-flows.md`, `docs/runtime-semantics.md`, `docs/the-sampler.md`, `docs/the-dashboard.md`, `web/README.md`, `web/BRANDING.md`.
- **Spelling & copy style:** British English across UI text, validation errors, comments, and docs (*colour, behaviour, utilisation, minimised, artefact*); Rust doc comments wrap code identifiers in double backticks (`` ``name`` ``); docs state current behaviour only and never cite line numbers.
- **Product scope rule:** Vigil is strictly a standalone system monitor — never reintroduce or describe Vigil using the removed "Vigil Hub" or "Vigil Pro" terms.
