#!/usr/bin/env python3
"""Plan and apply Vigil release version bumps across manifests and docs."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

SEMVER_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")
CARGO_VERSION_RE = re.compile(
    r'(?ms)(^\[package\][^\[]*?^\s*version\s*=\s*")(\d+\.\d+\.\d+)(")'
)
CARGO_LOCK_RE = re.compile(
    r'(?ms)(^\[\[package\]\]\r?\nname = "vigil"\r?\nversion = ")(\d+\.\d+\.\d+)(")'
)
PKG_JSON_RE = re.compile(
    r'(?m)(^\s*"name":\s*"system-monitor",\r?\n\s*"version":\s*")(\d+\.\d+\.\d+)(")'
)
PKG_LOCK_ROOT_RE = re.compile(
    r'(?m)(^\{\r?\n\s*"name":\s*"system-monitor",\r?\n\s*"version":\s*")(\d+\.\d+\.\d+)(")'
)
PKG_LOCK_SELF_RE = re.compile(
    r'(?m)(^\s*"":\s*\{\r?\n\s*"name":\s*"system-monitor",\r?\n\s*"version":\s*")(\d+\.\d+\.\d+)(")'
)
VERSION_TS_RE = re.compile(
    r'(?m)(^export const APP_VERSION = ")(\d+\.\d+\.\d+)(";)'
)
DASHBOARD_DOC_TABLE_RE = re.compile(
    r'(?m)(\| `app\.version` \|[^|]+\| `)(\d+\.\d+\.\d+)(` \|)'
)
DASHBOARD_DOC_DEV_RE = re.compile(
    r'(?m)(Under `npm run dev` the footer shows `)(\d+\.\d+\.\d+)(` unless `VITE_APP_VERSION` is)'
)
WEB_README_RE = re.compile(
    r'(?m)(\| `VITE_APP_VERSION` \| `APP_VERSION` in `src/version\.ts` \(`)(\d+\.\d+\.\d+)(`\) \|)'
)

VERSION_FILES = (
    "Cargo.toml",
    "Cargo.lock",
    "web/package.json",
    "web/package-lock.json",
    "web/src/version.ts",
    "docs/the-dashboard.md",
    "web/README.md",
)


def parse_semver(raw: str) -> tuple[int, int, int]:
    match = SEMVER_RE.match(raw.strip())
    if not match:
        raise ValueError(f"Invalid semantic version: {raw!r} (expected MAJOR.MINOR.PATCH)")
    return int(match.group(1)), int(match.group(2)), int(match.group(3))


def format_semver(parts: tuple[int, int, int]) -> str:
    return f"{parts[0]}.{parts[1]}.{parts[2]}"


def git(*args: str, cwd: Path) -> str:
    proc = subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    return proc.stdout


def cargo_version_from_text(toml_text: str) -> str:
    match = CARGO_VERSION_RE.search(toml_text)
    if not match:
        raise RuntimeError("Could not locate [package] version in Cargo.toml")
    return match.group(2)


def cargo_version_at_ref(ref: str, cwd: Path) -> str:
    raw = git("show", f"{ref}:Cargo.toml", cwd=cwd)
    return cargo_version_from_text(raw)


def detect_bump_kind(base_ref: str, head_ref: str, cwd: Path) -> str:
    raw = git(
        "log",
        "--no-merges",
        "--format=%s%x1f%b%x1e",
        f"{base_ref}..{head_ref}",
        cwd=cwd,
    )
    bump = "patch"
    for entry in raw.split("\x1e"):
        entry = entry.strip()
        if not entry:
            continue
        subject, _, body = entry.partition("\x1f")
        subject = subject.strip()
        if subject.startswith("chore(release):"):
            continue
        if re.match(r"^[a-z]+(\([^)]+\))?!:", subject) or "BREAKING CHANGE:" in body or "BREAKING-CHANGE:" in body:
            return "major"
        if re.match(r"^feat(\([^)]+\))?:", subject):
            bump = "minor"
    return bump


def bump_semver(base: tuple[int, int, int], kind: str) -> tuple[int, int, int]:
    major, minor, patch = base
    if kind == "major":
        return (major + 1, 0, 0)
    if kind == "minor":
        return (major, minor + 1, 0)
    if kind == "patch":
        return (major, minor, patch + 1)
    raise ValueError(f"Unsupported bump kind: {kind!r}")


def replace_once(path: Path, pattern: re.Pattern[str], version: str, label: str) -> None:
    with path.open("r", encoding="utf-8", newline="") as fh:
        raw = fh.read()
    updated, count = pattern.subn(rf"\g<1>{version}\g<3>", raw, count=1)
    if count != 1:
        raise RuntimeError(f"Failed to update {label} in {path}")
    with path.open("w", encoding="utf-8", newline="") as fh:
        fh.write(updated)


def cmd_plan(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    count_str = git("rev-list", "--count", f"{args.base_ref}..{args.head_ref}", cwd=root).strip()
    commit_count = int(count_str or "0")
    tree_diff = git("diff", "--name-only", args.base_ref, args.head_ref, cwd=root).strip()

    base_ver_str = cargo_version_at_ref(args.base_ref, root)
    head_ver_str = cargo_version_at_ref(args.head_ref, root)
    base_ver = parse_semver(base_ver_str)
    head_ver = parse_semver(head_ver_str)

    if (commit_count == 0 or not tree_diff) and not args.explicit_version:
        print("has_changes=false")
        print(f"base_version={base_ver_str}")
        print(f"next_version={base_ver_str}")
        print(f"tag=v{base_ver_str}")
        print("bump_kind=none")
        print(f"commit_count={commit_count}")
        return 0

    if args.explicit_version:
        next_ver = parse_semver(args.explicit_version)
        if next_ver <= base_ver:
            raise RuntimeError(
                f"Explicit version {args.explicit_version} must be greater than base {base_ver_str}"
            )
        bump_kind = "explicit"
    elif args.bump == "auto":
        if head_ver > base_ver:
            next_ver = head_ver
            bump_kind = "manual"
        else:
            bump_kind = detect_bump_kind(args.base_ref, args.head_ref, root)
            next_ver = bump_semver(base_ver, bump_kind)
    else:
        bump_kind = args.bump
        next_ver = bump_semver(base_ver, bump_kind)

    next_ver_str = format_semver(next_ver)
    print("has_changes=true")
    print(f"base_version={base_ver_str}")
    print(f"next_version={next_ver_str}")
    print(f"tag=v{next_ver_str}")
    print(f"bump_kind={bump_kind}")
    print(f"commit_count={commit_count}")
    return 0


def cmd_apply(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    version = format_semver(parse_semver(args.version))

    replace_once(root / "Cargo.toml", CARGO_VERSION_RE, version, "[package].version")
    replace_once(root / "Cargo.lock", CARGO_LOCK_RE, version, "vigil lockfile version")
    replace_once(root / "web/package.json", PKG_JSON_RE, version, "web/package.json version")
    replace_once(
        root / "web/package-lock.json",
        PKG_LOCK_ROOT_RE,
        version,
        "web/package-lock.json root version",
    )
    replace_once(
        root / "web/package-lock.json",
        PKG_LOCK_SELF_RE,
        version,
        'web/package-lock.json packages[""] version',
    )
    replace_once(root / "web/src/version.ts", VERSION_TS_RE, version, "APP_VERSION")
    replace_once(
        root / "docs/the-dashboard.md",
        DASHBOARD_DOC_TABLE_RE,
        version,
        "docs/the-dashboard.md table default",
    )
    replace_once(
        root / "docs/the-dashboard.md",
        DASHBOARD_DOC_DEV_RE,
        version,
        "docs/the-dashboard.md dev fallback",
    )
    replace_once(
        root / "web/README.md",
        WEB_README_RE,
        version,
        "web/README.md VITE_APP_VERSION default",
    )

    print(f"Applied Vigil version {version} to {len(VERSION_FILES)} files.")
    return 0


def cmd_notes(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    version = format_semver(parse_semver(args.version))
    raw_log = git(
        "log",
        "--no-merges",
        "--format=- %s (`%h`)",
        f"{args.base_ref}..{args.head_ref}",
        cwd=root,
    ).strip()
    commits = [
        line
        for line in raw_log.splitlines()
        if line.strip() and not line.startswith("- chore(release):")
    ]
    commit_block = "\n".join(commits) if commits else "- Version bump only."
    files_block = "\n".join(f"- `{path}`" for path in VERSION_FILES)

    body = "\n".join(
        [
            f"## Release `v{version}`",
            "",
            f"Automated release preparation from `develop` (`{args.base_version}` -> `{version}`, bump: `{args.bump_kind}`).",
            "",
            "### Changes since `main`",
            "",
            commit_block,
            "",
            "### Version files updated",
            "",
            files_block,
            "",
            "### What happens when merged",
            "",
            f"Merging this pull request into `main` triggers **Release**, which builds and smoke-tests `vigil.exe` (Windows x64), Linux (`x86_64` / `aarch64`) `.tar.gz` archives and `.deb` packages, and macOS (`arm64` / `x86_64`) `.tar.gz` archives for `v{version}`, computes unified `SHA256SUMS.txt`, renders Scoop, Homebrew, and WinGet manifests, tags `v{version}`, and publishes the GitHub Release.",
            "",
        ]
    )

    if args.output:
        Path(args.output).write_text(body, encoding="utf-8", newline="\n")
    else:
        print(body)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Manage Vigil release version bumps.")
    parser.add_argument("--root", default=".", help="Repository root directory.")
    sub = parser.add_subparsers(dest="command", required=True)

    plan_p = sub.add_parser("plan", help="Determine next version from git history.")
    plan_p.add_argument("--base-ref", default="origin/main")
    plan_p.add_argument("--head-ref", default="HEAD")
    plan_p.add_argument("--bump", choices=["auto", "patch", "minor", "major"], default="auto")
    plan_p.add_argument("--explicit-version", default="")
    plan_p.set_defaults(func=cmd_plan)

    apply_p = sub.add_parser("apply", help="Apply a version across manifests and docs.")
    apply_p.add_argument("--version", required=True)
    apply_p.set_defaults(func=cmd_apply)

    notes_p = sub.add_parser("notes", help="Generate release PR body Markdown.")
    notes_p.add_argument("--base-ref", default="origin/main")
    notes_p.add_argument("--head-ref", default="origin/develop")
    notes_p.add_argument("--base-version", required=True)
    notes_p.add_argument("--version", required=True)
    notes_p.add_argument("--bump-kind", default="patch")
    notes_p.add_argument("--output", default="")
    notes_p.set_defaults(func=cmd_notes)

    parsed = parser.parse_args()
    try:
        return parsed.func(parsed)
    except Exception as exc:  # noqa: BLE001 - clean CLI diagnostics
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
