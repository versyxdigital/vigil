#!/usr/bin/env python3
"""Build multi-platform Vigil release archives, .deb packages, checksums, and manifests."""

from __future__ import annotations

import argparse
import datetime
import gzip
import hashlib
import io
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

SEMVER_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
HEX64_RE = re.compile(r"^[0-9a-fA-F]{64}$")
PLACEHOLDER_RE = re.compile(r"\{\{[^{}]+\}\}")
GLIBC_VER_RE = re.compile(r"\bGLIBC_(\d+\.\d+(?:\.\d+)?)\b")

MAX_CHECKSUMS_BYTES = 64 * 1024
DEFAULT_EPOCH = 1704067200  # 2024-01-01T00:00:00Z

VALID_PLATFORMS = (
    "linux-x86_64",
    "linux-aarch64",
    "macos-arm64",
    "macos-x86_64",
)
VALID_DEB_ARCHES = ("amd64", "arm64")

SYSTEMD_NOTIFY_BLOCK_RE = re.compile(
    r"(?m)^Type=simple\n"
    r"(?:#[^\n]*\n)*"
    r"(?=# User=|User=<user>)"
)


def parse_semver(raw: str) -> str:
    value = raw.strip()
    if not SEMVER_RE.match(value):
        raise ValueError(f"Invalid semantic version: {raw!r} (expected MAJOR.MINOR.PATCH)")
    return value


def parse_release_date(raw: str) -> str:
    value = raw.strip()
    if not DATE_RE.match(value):
        raise ValueError(f"Invalid release date: {raw!r} (expected YYYY-MM-DD)")
    datetime.datetime.strptime(value, "%Y-%m-%d")
    return value


def resolve_epoch(raw: str | int | None) -> int:
    if raw is not None and str(raw).strip() != "":
        epoch = int(str(raw).strip())
    else:
        env_raw = os.environ.get("SOURCE_DATE_EPOCH", "").strip()
        epoch = int(env_raw) if env_raw else DEFAULT_EPOCH
    if epoch < 0:
        raise ValueError(f"Invalid SOURCE_DATE_EPOCH: {epoch}")
    return epoch


def read_text_lf(path: Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n").replace("\r", "\n")


def write_text_lf(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    normalised = text.replace("\r\n", "\n").replace("\r", "\n")
    path.write_text(normalised, encoding="utf-8", newline="\n")


def render_template(template_text: str, values: dict[str, str], label: str) -> str:
    rendered = template_text.replace("\r\n", "\n").replace("\r", "\n")
    for key, val in values.items():
        rendered = rendered.replace(f"{{{{{key}}}}}", val)
    leftover = PLACEHOLDER_RE.findall(rendered)
    if leftover:
        raise RuntimeError(f"Unresolved template placeholders in {label}: {sorted(set(leftover))}")
    return rendered


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(64 * 1024)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest().lower()


def parse_sha256sums(content: str) -> dict[str, str]:
    """Parse ``SHA256SUMS.txt`` strictly, rejecting duplicate conflicting digests."""
    cleaned = content.removeprefix("\ufeff").replace("\r\n", "\n").replace("\r", "\n")
    entries: dict[str, str] = {}
    for line_no, raw_line in enumerate(cleaned.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        parts = re.split(r"[ \t]+", line, maxsplit=1)
        if len(parts) != 2:
            raise ValueError(f"Malformed SHA256SUMS line {line_no}: {raw_line!r}")
        digest, rest = parts[0], parts[1].strip()
        if not HEX64_RE.match(digest):
            raise ValueError(f"Invalid SHA-256 digest on line {line_no}: {digest!r}")
        filename = rest.removeprefix("*").strip()
        if not filename or filename in (".", "..") or "/" in filename or "\\" in filename:
            raise ValueError(f"Invalid asset filename on line {line_no}: {filename!r}")
        lower = digest.lower()
        if filename in entries and entries[filename] != lower:
            raise ValueError(f"Conflicting SHA-256 entries for {filename!r}")
        entries[filename] = lower
    return entries


def adapt_systemd_unit(raw: str) -> str:
    """Adapt ``systemd/vigil.service`` for the packaged Debian/Ubuntu unit."""
    text = raw.replace("\r\n", "\n").replace("\r", "\n")

    text, type_count = SYSTEMD_NOTIFY_BLOCK_RE.subn(
        "Type=notify\nWatchdogSec=30s\n",
        text,
        count=1,
    )
    if type_count != 1:
        raise RuntimeError("Could not replace Type=simple block in systemd/vigil.service")

    text, user_count = re.subn(r"(?m)^User=<user>$", "User=vigil", text, count=1)
    if user_count != 1:
        raise RuntimeError("Could not replace User=<user> in systemd/vigil.service")

    text, group_count = re.subn(r"(?m)^Group=<group>$", "Group=vigil", text, count=1)
    if group_count != 1:
        raise RuntimeError("Could not replace Group=<group> in systemd/vigil.service")

    text, exec_count = re.subn(
        r"(?m)^ExecStart=/usr/local/bin/vigil --port=4700 --address=0\.0\.0\.0$",
        "EnvironmentFile=-/etc/default/vigil\nExecStart=/usr/bin/vigil $VIGIL_ARGS",
        text,
        count=1,
    )
    if exec_count != 1:
        raise RuntimeError("Could not replace ExecStart in systemd/vigil.service")

    for forbidden in ("<user>", "<group>", "/usr/local/bin/vigil"):
        if forbidden in text:
            raise RuntimeError(f"Packaged systemd unit still contains forbidden token {forbidden!r}")

    if not text.endswith("\n"):
        text += "\n"
    return text


def build_debian_copyright(license_text: str) -> str:
    normalised = license_text.replace("\r\n", "\n").replace("\r", "\n").rstrip("\n")
    body_lines = [
        f" {line}" if line.strip() else " ."
        for line in normalised.splitlines()
    ]
    return "\n".join(
        [
            "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/",
            "Upstream-Name: vigil",
            "Source: https://github.com/versyxdigital/vigil",
            "",
            "Files: *",
            "Copyright: 2022-2026 Chris Rowles <chris@versyx.digital>",
            "License: MIT",
            *body_lines,
            "",
        ]
    )


def create_reproducible_tarball(
    binary_path: Path,
    version: str,
    platform: str,
    output_path: Path,
    root: Path,
    epoch: int,
) -> Path:
    version = parse_semver(version)
    if platform not in VALID_PLATFORMS:
        raise ValueError(f"Unsupported archive platform: {platform!r}")
    if not binary_path.is_file() or binary_path.stat().st_size == 0:
        raise FileNotFoundError(f"Release binary missing or empty: {binary_path}")

    readme_path = root / "README.md"
    license_path = root / "LICENSE"
    if not readme_path.is_file():
        raise FileNotFoundError(f"Missing repository file: {readme_path}")
    if not license_path.is_file():
        raise FileNotFoundError(f"Missing repository file: {license_path}")

    prefix = f"vigil-v{version}-{platform}"
    members: list[tuple[str, bytes, int]] = [
        (f"{prefix}/LICENSE", read_text_lf(license_path).encode("utf-8"), 0o644),
        (f"{prefix}/README.md", read_text_lf(readme_path).encode("utf-8"), 0o644),
        (f"{prefix}/vigil", binary_path.read_bytes(), 0o755),
    ]
    if platform.startswith("linux-"):
        unit_path = root / "systemd" / "vigil.service"
        if not unit_path.is_file():
            raise FileNotFoundError(f"Missing systemd unit: {unit_path}")
        members.append(
            (
                f"{prefix}/systemd/vigil.service",
                read_text_lf(unit_path).encode("utf-8"),
                0o644,
            )
        )

    members.sort(key=lambda item: item[0])
    output_path.parent.mkdir(parents=True, exist_ok=True)
    with output_path.open("wb") as raw_fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw_fh, mtime=epoch) as gz_fh:
            with tarfile.open(fileobj=gz_fh, mode="w", format=tarfile.GNU_FORMAT) as tar:
                for arcname, payload, mode in members:
                    info = tarfile.TarInfo(name=arcname)
                    info.size = len(payload)
                    info.mode = mode
                    info.mtime = epoch
                    info.uid = 0
                    info.gid = 0
                    info.uname = "root"
                    info.gname = "root"
                    info.type = tarfile.REGTYPE
                    tar.addfile(info, io.BytesIO(payload))

    return output_path


def _normalise_tree_permissions_and_mtimes(stage_dir: Path, epoch: int) -> None:
    """Normalise directory modes to 0755 and clamp all mtimes bottom-up."""
    dirs: list[Path] = [stage_dir]
    files: list[Path] = []
    for entry in stage_dir.rglob("*"):
        if entry.is_dir():
            dirs.append(entry)
        elif entry.is_file():
            files.append(entry)

    for directory in dirs:
        os.chmod(directory, 0o755)
    for file_path in files:
        os.utime(file_path, (epoch, epoch))
    # Set directory mtimes deepest-first so child updates do not overwrite parents.
    for directory in sorted(dirs, key=lambda p: len(p.parts), reverse=True):
        os.utime(directory, (epoch, epoch))


def parse_max_glibc_version(readelf_output: str) -> str | None:
    """Return the highest ``GLIBC_X.Y[.Z]`` symbol version from ``readelf -V`` output."""
    versions = GLIBC_VER_RE.findall(readelf_output)
    if not versions:
        return None

    def version_key(ver: str) -> tuple[int, ...]:
        return tuple(int(part) for part in ver.split("."))

    return max(versions, key=version_key)


def detect_linux_depends(binary_path: Path) -> str:
    """Detect a versioned ``libc6`` dependency from ELF symbol versions when available."""
    readelf = shutil.which("readelf")
    if not readelf:
        return "libc6"
    proc = subprocess.run(
        [readelf, "-V", str(binary_path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if proc.returncode != 0:
        return "libc6"
    max_glibc = parse_max_glibc_version(proc.stdout)
    return f"libc6 (>= {max_glibc})" if max_glibc else "libc6"


def stage_deb_tree(
    binary_path: Path,
    version: str,
    arch: str,
    stage_dir: Path,
    root: Path,
    depends: str = "libc6",
    epoch: int = DEFAULT_EPOCH,
) -> Path:
    version = parse_semver(version)
    if arch not in VALID_DEB_ARCHES:
        raise ValueError(f"Unsupported Debian architecture: {arch!r}")
    if "\r" in depends or "\n" in depends:
        raise ValueError("Invalid Depends header value: newlines are not permitted")
    if not binary_path.is_file() or binary_path.stat().st_size == 0:
        raise FileNotFoundError(f"Release binary missing or empty: {binary_path}")

    resolved_depends = (
        detect_linux_depends(binary_path)
        if depends.strip().lower() == "auto"
        else (depends.strip() or "libc6")
    )

    deb_tmpl_dir = root / "packaging" / "deb"
    systemd_src = root / "systemd" / "vigil.service"
    license_src = root / "LICENSE"

    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    stage_dir.mkdir(parents=True, exist_ok=True)

    # Payload files
    bin_dst = stage_dir / "usr" / "bin" / "vigil"
    bin_dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(binary_path, bin_dst)
    os.chmod(bin_dst, 0o755)

    unit_dst = stage_dir / "usr" / "lib" / "systemd" / "system" / "vigil.service"
    write_text_lf(unit_dst, adapt_systemd_unit(read_text_lf(systemd_src)))
    os.chmod(unit_dst, 0o644)

    default_dst = stage_dir / "etc" / "default" / "vigil"
    write_text_lf(default_dst, read_text_lf(deb_tmpl_dir / "vigil.default"))
    os.chmod(default_dst, 0o644)

    copyright_dst = stage_dir / "usr" / "share" / "doc" / "vigil" / "copyright"
    write_text_lf(copyright_dst, build_debian_copyright(read_text_lf(license_src)))
    os.chmod(copyright_dst, 0o644)

    # Compute installed size in KiB across payload files only (excluding DEBIAN/).
    payload_bytes = sum(
        p.stat().st_size for p in stage_dir.rglob("*") if p.is_file()
    )
    installed_size_kb = max(1, math.ceil(payload_bytes / 1024))

    # DEBIAN control metadata and maintainer scripts
    debian_dir = stage_dir / "DEBIAN"
    debian_dir.mkdir(parents=True, exist_ok=True)

    control_text = render_template(
        read_text_lf(deb_tmpl_dir / "control.tmpl"),
        {
            "VERSION": version,
            "DEB_ARCH": arch,
            "INSTALLED_SIZE_KB": str(installed_size_kb),
            "DEPENDS": resolved_depends,
        },
        "packaging/deb/control.tmpl",
    )
    if not control_text.endswith("\n"):
        control_text += "\n"
    write_text_lf(debian_dir / "control", control_text)
    os.chmod(debian_dir / "control", 0o644)

    conffiles_dst = debian_dir / "conffiles"
    write_text_lf(conffiles_dst, read_text_lf(deb_tmpl_dir / "conffiles"))
    os.chmod(conffiles_dst, 0o644)

    for script_name in ("postinst", "prerm", "postrm"):
        dst = debian_dir / script_name
        write_text_lf(dst, read_text_lf(deb_tmpl_dir / script_name))
        os.chmod(dst, 0o755)

    _normalise_tree_permissions_and_mtimes(stage_dir, epoch)
    return stage_dir


def build_deb_package(
    binary_path: Path,
    version: str,
    arch: str,
    output_path: Path,
    root: Path,
    depends: str = "libc6",
    epoch: int = DEFAULT_EPOCH,
) -> Path:
    output_path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="vigil-deb-stage-") as tmp:
        stage_dir = Path(tmp) / f"vigil_{version}_{arch}"
        stage_deb_tree(
            binary_path=binary_path,
            version=version,
            arch=arch,
            stage_dir=stage_dir,
            root=root,
            depends=depends,
            epoch=epoch,
        )
        env = os.environ.copy()
        env["SOURCE_DATE_EPOCH"] = str(epoch)
        subprocess.run(
            [
                "dpkg-deb",
                "-Zxz",
                "--root-owner-group",
                "--build",
                str(stage_dir),
                str(output_path),
            ],
            check=True,
            env=env,
        )
    if not output_path.is_file() or output_path.stat().st_size == 0:
        raise RuntimeError(f"dpkg-deb did not produce expected package: {output_path}")
    return output_path


def write_checksums(
    assets_dir: Path,
    output_path: Path,
    required_assets: list[str] | None = None,
) -> dict[str, str]:
    if not assets_dir.is_dir():
        raise FileNotFoundError(f"Assets directory does not exist: {assets_dir}")

    output_resolved = output_path.resolve()
    files = sorted(
        (
            p
            for p in assets_dir.iterdir()
            if p.is_file() and p.resolve() != output_resolved
        ),
        key=lambda p: p.name,
    )
    if not files:
        raise RuntimeError(f"No release assets found in {assets_dir}")

    digests: dict[str, str] = {}
    lines: list[str] = []
    for path in files:
        digest = sha256_file(path)
        digests[path.name] = digest
        lines.append(f"{digest}  {path.name}")

    for required in required_assets or []:
        if required not in digests:
            raise RuntimeError(f"Required release asset missing from {assets_dir}: {required}")

    content = "\n".join(lines) + "\n"
    encoded = content.encode("utf-8")
    if len(encoded) > MAX_CHECKSUMS_BYTES:
        raise RuntimeError(
            f"SHA256SUMS.txt exceeds updater limit ({len(encoded)} > {MAX_CHECKSUMS_BYTES} bytes)"
        )

    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_bytes(encoded)
    return digests


def render_manifests(
    version: str,
    release_date: str,
    checksums_path: Path,
    out_dir: Path,
    root: Path,
    epoch: int,
    require_debs: bool = True,
) -> dict[str, Path]:
    version = parse_semver(version)
    release_date = parse_release_date(release_date)
    digests = parse_sha256sums(checksums_path.read_text(encoding="utf-8"))

    expected_assets = {
        "windows_x64": "vigil.exe",
        "linux_x64": f"vigil-v{version}-linux-x86_64.tar.gz",
        "linux_arm64": f"vigil-v{version}-linux-aarch64.tar.gz",
        "macos_arm64": f"vigil-v{version}-macos-arm64.tar.gz",
        "macos_x64": f"vigil-v{version}-macos-x86_64.tar.gz",
    }
    if require_debs:
        expected_assets["deb_amd64"] = f"vigil_{version}_amd64.deb"
        expected_assets["deb_arm64"] = f"vigil_{version}_arm64.deb"

    missing = [name for name in expected_assets.values() if name not in digests]
    if missing:
        raise RuntimeError(
            f"{checksums_path} is missing required release asset digest(s): {', '.join(missing)}"
        )

    tokens = {
        "VERSION": version,
        "RELEASE_DATE": release_date,
        "SHA256_WINDOWS_X64": digests[expected_assets["windows_x64"]],
        "SHA256_WINDOWS_X64_UPPER": digests[expected_assets["windows_x64"]].upper(),
        "SHA256_LINUX_X64": digests[expected_assets["linux_x64"]],
        "SHA256_LINUX_ARM64": digests[expected_assets["linux_arm64"]],
        "SHA256_MACOS_ARM64": digests[expected_assets["macos_arm64"]],
        "SHA256_MACOS_X64": digests[expected_assets["macos_x64"]],
    }

    pkg_root = root / "packaging"
    out_dir.mkdir(parents=True, exist_ok=True)
    outputs: dict[str, Path] = {}

    # 1. Scoop manifest
    scoop_text = render_template(
        read_text_lf(pkg_root / "scoop" / "vigil.json.tmpl"),
        tokens,
        "packaging/scoop/vigil.json.tmpl",
    )
    scoop_parsed = json.loads(scoop_text)
    if scoop_parsed.get("version") != version:
        raise RuntimeError("Rendered Scoop manifest version mismatch")
    if scoop_parsed["architecture"]["64bit"]["hash"] != tokens["SHA256_WINDOWS_X64"]:
        raise RuntimeError("Rendered Scoop manifest SHA-256 mismatch")
    scoop_path = out_dir / "vigil.json"
    write_text_lf(scoop_path, scoop_text)
    outputs["scoop"] = scoop_path

    # 2. Homebrew formula
    brew_text = render_template(
        read_text_lf(pkg_root / "homebrew" / "vigil.rb.tmpl"),
        tokens,
        "packaging/homebrew/vigil.rb.tmpl",
    )
    brew_path = out_dir / "vigil.rb"
    write_text_lf(brew_path, brew_text)
    outputs["homebrew"] = brew_path

    # 3. WinGet manifests + reproducible zip bundle
    winget_rel_dir = Path("manifests") / "v" / "VersyxDigital" / "Vigil" / version
    winget_dir = out_dir / "winget" / winget_rel_dir
    winget_dir.mkdir(parents=True, exist_ok=True)

    winget_files = (
        ("VersyxDigital.Vigil.yaml.tmpl", "VersyxDigital.Vigil.yaml"),
        ("VersyxDigital.Vigil.installer.yaml.tmpl", "VersyxDigital.Vigil.installer.yaml"),
        ("VersyxDigital.Vigil.locale.en-US.yaml.tmpl", "VersyxDigital.Vigil.locale.en-US.yaml"),
    )
    rendered_winget: list[tuple[str, bytes]] = []
    for tmpl_name, out_name in winget_files:
        rendered = render_template(
            read_text_lf(pkg_root / "winget" / tmpl_name),
            tokens,
            f"packaging/winget/{tmpl_name}",
        )
        dst = winget_dir / out_name
        write_text_lf(dst, rendered)
        arc_rel = (winget_rel_dir / out_name).as_posix()
        rendered_winget.append((arc_rel, rendered.encode("utf-8")))
        outputs[f"winget:{out_name}"] = dst

    zip_dt = datetime.datetime.fromtimestamp(max(epoch, 315532800), tz=datetime.timezone.utc)
    zip_time = (zip_dt.year, zip_dt.month, zip_dt.day, zip_dt.hour, zip_dt.minute, zip_dt.second)
    winget_zip = out_dir / f"vigil-v{version}-winget.zip"
    with zipfile.ZipFile(winget_zip, mode="w", compression=zipfile.ZIP_DEFLATED) as zf:
        for arcname, payload in sorted(rendered_winget, key=lambda item: item[0]):
            zinfo = zipfile.ZipInfo(filename=arcname, date_time=zip_time)
            zinfo.compress_type = zipfile.ZIP_DEFLATED
            zinfo.external_attr = 0o644 << 16
            zf.writestr(zinfo, payload)
    outputs["winget_zip"] = winget_zip

    return outputs


def build_release_notes_header(version: str) -> str:
    version = parse_semver(version)
    tag = f"v{version}"
    return "\n".join(
        [
            "### Downloads & Quick Start",
            "",
            "- **Windows 10 / 11 (x64)**: Download **`vigil.exe`** and run it — Vigil starts in the system tray with the embedded web dashboard on `http://localhost:4500`, native compact monitor, 36 px HUD strip, Settings, and built-in self-updater (verified against `SHA256SUMS.txt`).",
            f"  - **Scoop**: `scoop install https://github.com/versyxdigital/vigil/releases/download/{tag}/vigil.json`",
            f"  - **WinGet**: Ready-to-use schema `1.9.0` manifests are bundled in `vigil-{tag}-winget.zip`.",
            f"- **macOS (Apple Silicon & Intel)**: Download `vigil-{tag}-macos-arm64.tar.gz` or `vigil-{tag}-macos-x86_64.tar.gz`, or install the attached Homebrew formula (`vigil.rb`) via a tap (`brew tap-new \"$USER/local\" && cp vigil.rb \"$(brew --repo \"$USER/local\")/Formula/vigil.rb\" && brew install \"$USER/local/vigil\"`, plus `brew services start vigil`).",
            f"- **Linux (Debian / Ubuntu `.deb`)**: Download `vigil_{version}_amd64.deb` or `vigil_{version}_arm64.deb` (bundles `vigil.service` and `/etc/default/vigil`) and run `sudo apt install ./vigil_{version}_amd64.deb && sudo systemctl enable --now vigil`.",
            f"- **Linux (`.tar.gz`)**: Download `vigil-{tag}-linux-x86_64.tar.gz` or `vigil-{tag}-linux-aarch64.tar.gz` (includes `systemd/vigil.service`).",
            "- **Verification**: Verify every binary, archive, and `.deb` package against **`SHA256SUMS.txt`**.",
            "",
        ]
    )


def cmd_archive(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    epoch = resolve_epoch(args.source_date_epoch)
    out = create_reproducible_tarball(
        binary_path=Path(args.binary).resolve(),
        version=args.version,
        platform=args.platform,
        output_path=Path(args.output).resolve(),
        root=root,
        epoch=epoch,
    )
    print(f"Created archive: {out} ({out.stat().st_size} bytes)")
    return 0


def cmd_deb(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    binary = Path(args.binary).resolve()
    epoch = resolve_epoch(args.source_date_epoch)
    if args.stage_only:
        if not args.stage_dir:
            raise ValueError("--stage-dir is required with --stage-only")
        staged = stage_deb_tree(
            binary_path=binary,
            version=args.version,
            arch=args.arch,
            stage_dir=Path(args.stage_dir).resolve(),
            root=root,
            depends=args.depends,
            epoch=epoch,
        )
        print(f"Staged Debian tree: {staged}")
        return 0

    if not args.output:
        raise ValueError("--output is required unless --stage-only is specified")
    out = build_deb_package(
        binary_path=binary,
        version=args.version,
        arch=args.arch,
        output_path=Path(args.output).resolve(),
        root=root,
        depends=args.depends,
        epoch=epoch,
    )
    print(f"Built Debian package: {out} ({out.stat().st_size} bytes)")
    return 0


def cmd_checksums(args: argparse.Namespace) -> int:
    digests = write_checksums(
        assets_dir=Path(args.dir).resolve(),
        output_path=Path(args.output).resolve(),
        required_assets=args.require_asset,
    )
    print(f"Wrote {len(digests)} SHA-256 entries to {args.output}")
    return 0


def cmd_manifests(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve()
    epoch = resolve_epoch(args.source_date_epoch)
    outputs = render_manifests(
        version=args.version,
        release_date=args.release_date,
        checksums_path=Path(args.checksums).resolve(),
        out_dir=Path(args.out_dir).resolve(),
        root=root,
        epoch=epoch,
        require_debs=not args.no_require_debs,
    )
    print(f"Rendered {len(outputs)} packaging artefacts into {args.out_dir}")
    return 0


def cmd_release_notes(args: argparse.Namespace) -> int:
    text = build_release_notes_header(args.version)
    if args.output:
        write_text_lf(Path(args.output), text)
    else:
        print(text, end="")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Package Vigil multi-platform releases.")
    parser.add_argument("--root", default=".", help="Repository root directory.")
    sub = parser.add_subparsers(dest="command", required=True)

    arc_p = sub.add_parser("archive", help="Create a reproducible .tar.gz release archive.")
    arc_p.add_argument("--binary", required=True)
    arc_p.add_argument("--version", required=True)
    arc_p.add_argument("--platform", required=True, choices=VALID_PLATFORMS)
    arc_p.add_argument("--output", required=True)
    arc_p.add_argument("--source-date-epoch", default="")
    arc_p.set_defaults(func=cmd_archive)

    deb_p = sub.add_parser("deb", help="Build or stage a Debian/Ubuntu .deb package.")
    deb_p.add_argument("--binary", required=True)
    deb_p.add_argument("--version", required=True)
    deb_p.add_argument("--arch", required=True, choices=VALID_DEB_ARCHES)
    deb_p.add_argument("--output", default="")
    deb_p.add_argument("--stage-only", action="store_true")
    deb_p.add_argument("--stage-dir", default="")
    deb_p.add_argument("--depends", default="auto")
    deb_p.add_argument("--source-date-epoch", default="")
    deb_p.set_defaults(func=cmd_deb)

    sum_p = sub.add_parser("checksums", help="Generate unified SHA256SUMS.txt.")
    sum_p.add_argument("--dir", required=True)
    sum_p.add_argument("--output", required=True)
    sum_p.add_argument("--require-asset", action="append", default=[])
    sum_p.set_defaults(func=cmd_checksums)

    man_p = sub.add_parser("manifests", help="Render Scoop, Homebrew, and WinGet manifests.")
    man_p.add_argument("--version", required=True)
    man_p.add_argument("--release-date", required=True)
    man_p.add_argument("--checksums", required=True)
    man_p.add_argument("--out-dir", required=True)
    man_p.add_argument("--source-date-epoch", default="")
    man_p.add_argument("--no-require-debs", action="store_true")
    man_p.set_defaults(func=cmd_manifests)

    notes_p = sub.add_parser("release-notes", help="Render multi-platform release notes header.")
    notes_p.add_argument("--version", required=True)
    notes_p.add_argument("--output", default="")
    notes_p.set_defaults(func=cmd_release_notes)

    parsed = parser.parse_args()
    try:
        return parsed.func(parsed)
    except Exception as exc:  # noqa: BLE001 - clean CLI diagnostics
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
