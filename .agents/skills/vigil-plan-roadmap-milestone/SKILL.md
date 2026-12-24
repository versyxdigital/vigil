---
name: vigil-plan-roadmap-milestone
description: >-
  Plan and implement a numbered milestone from ROADMAP.md with an approval-gated
  phased plan, per-phase review/fix/re-review loops (blockers, warnings,
  suggestions, and nits), and a final milestone review. Use when the user runs
  /vigil-plan-roadmap-milestone <n> or asks to plan and build a Vigil roadmap
  milestone end to end.
---

# Plan & Execute Vigil Roadmap Milestone

Use this workflow to turn a numbered milestone from `ROADMAP.md` into an
approved phased implementation plan, execute each phase with a strict
review-fix-re-review loop, and finish with a holistic final review.

## Inputs

- Extract the target milestone number `<n>` from the user's message (for
  example, `9` from `/vigil-plan-roadmap-milestone 9`).
- If no milestone number was supplied, read `ROADMAP.md` and ask the user which
  milestone to target before starting.
- If Milestone `<n>` is already marked shipped (`[x]`) in `ROADMAP.md`, stop
  and confirm with the user before proceeding.

## Procedure

### 1. Scope & Plan (no code edits yet)

1. Read `ROADMAP.md` at the repository root and locate section `## <n>. ...`,
   noting every feature item, its **Target layers** (`collector-core`,
   `native-desktop`, `web-dashboard`), and its full scope.
2. Read the relevant project documentation (`docs/ARCHITECTURE.md` plus the
   specific docs and `web/BRANDING.md` covering the affected layers) and the
   matching layer skills:
   - `collector-core` -> `.agents/skills/vigil-collector-core/SKILL.md`
   - `native-desktop` -> `.agents/skills/vigil-native-desktop/SKILL.md`
   - `web-dashboard` -> `.agents/skills/vigil-web-dashboard/SKILL.md`
3. Inspect the relevant source files so the plan reflects the current codebase
   accurately.
4. Create a structured, phased **implementation plan** artifact requesting user
   approval (`RequestFeedback: true`). Break Milestone `<n>` into cleanly
   scoped, independently testable phases listing:
   - Goal and milestone items covered by each phase.
   - Exact files to add or modify across Rust, Slint (`ui/`), and Vue (`web/`).
   - Key invariants and edge cases (non-blocking single-threaded Tokio runtime,
     no panics on external inputs, cross-platform `#[cfg(...)]` and MinGW
     compatibility, UI/branding parity).
   - Tests (Rust `#[cfg(test)]`, Vitest, headless Slint preview checks where
     relevant) and documentation updates (`ROADMAP.md` checkboxes/statuses,
     `docs/`, `README.md`, and `.agents/skills/` if any invariant changes).
5. **Wait for user approval** before editing any repository files.

### 2. Phase-by-Phase Execution & Review Loop

Once the plan is approved, work through one phase at a time:

1. **Implement the phase** completely, including tests and documentation
   updates for any changed behaviour.
2. **Review the phase diff** critically and categorise every finding into:
   - **Blockers** — correctness bugs, panics, runtime blocking, Win32/lifecycle
     or concurrency defects, regressions, broken invariants, or missed
     milestone requirements.
   - **Warnings** — edge cases, error handling gaps, cross-platform/MinGW
     issues, avoidable allocations/overhead, missing test coverage, or stale
     documentation.
   - **Suggestions** — cleaner structure, maintainability, visual/UX parity
     across Compact, HUD, Settings, and Web, or stronger assertions.
   - **Nits** — naming, formatting, `///`/`//!` doc comments, double-backtick
     code names in comments, and British spelling.
3. **Fix all findings** (blockers, warnings, suggestions, and nits) and run the
   relevant checks for the touched layers (`cargo fmt --check`,
   `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `web/`
   checks when `web/` changed).
4. **Re-review the updated phase diff** to verify every finding is resolved and
   no new issues were introduced. Only advance to the next phase once the
   re-review is clean.

### 3. Final Review & Verification

When all phases are complete:

1. Perform a **final holistic review** across the entire milestone diff against
   every bullet and scope requirement in `ROADMAP.md` section `## <n>.`,
   checking cross-phase interactions, UI/branding parity, documentation
   consistency, `.agents/skills/` invariants, and `ROADMAP.md` item status
   updates.
2. Run the full verification workflow in
   `.agents/skills/vigil-verify-release/SKILL.md` (Rust + Vue CI checks, and
   headless Slint previews / E2E / smoke tests where applicable).
3. Fix any remaining blockers, warnings, suggestions, or nits, re-review, and
   re-verify until completely clean.
4. Report a concise summary covering completed phases, review findings fixed
   per phase and in the final review, and verification results.
