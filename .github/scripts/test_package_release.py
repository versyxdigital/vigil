#!/usr/bin/env python3
"""Unit tests for Vigil's multi-platform release packaging and smoke-test helpers."""

from __future__ import annotations

import hashlib
import json
import os
import stat
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPTS_DIR.parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import package_release  # noqa: E402
import smoke_test  # noqa: E402


class PackageReleaseTests(unittest.TestCase):
    def test_adapt_systemd_unit_transforms_repo_unit_cleanly(self) -> None:
        raw = package_release.read_text_lf(REPO_ROOT / "systemd" / "vigil.service")
        adapted = package_release.adapt_systemd_unit(raw)

        self.assertIn("Type=notify\nWatchdogSec=30s\n", adapted)
        self.assertIn("User=vigil\n", adapted)
        self.assertIn("Group=vigil\n", adapted)
        self.assertIn("EnvironmentFile=-/etc/default/vigil\n", adapted)
        self.assertIn("ExecStart=/usr/bin/vigil $VIGIL_ARGS\n", adapted)
        self.assertNotIn("<user>", adapted)
        self.assertNotIn("<group>", adapted)
        self.assertNotIn("/usr/local/bin/vigil", adapted)
        self.assertNotIn("\r", adapted)

    def test_create_reproducible_tarball_linux_and_macos(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            fake_bin = tmp_dir / "vigil"
            fake_bin.write_bytes(b"\x7fELF-fake-binary-payload")

            linux_a = tmp_dir / "linux-a.tar.gz"
            linux_b = tmp_dir / "linux-b.tar.gz"
            package_release.create_reproducible_tarball(
                binary_path=fake_bin,
                version="1.13.0",
                platform="linux-x86_64",
                output_path=linux_a,
                root=REPO_ROOT,
                epoch=1760000000,
            )
            package_release.create_reproducible_tarball(
                binary_path=fake_bin,
                version="1.13.0",
                platform="linux-x86_64",
                output_path=linux_b,
                root=REPO_ROOT,
                epoch=1760000000,
            )
            # Byte-for-byte deterministic output.
            self.assertEqual(linux_a.read_bytes(), linux_b.read_bytes())

            with tarfile.open(linux_a, "r:gz") as tf:
                names = tf.getnames()
                self.assertEqual(
                    names,
                    [
                        "vigil-v1.13.0-linux-x86_64/LICENSE",
                        "vigil-v1.13.0-linux-x86_64/README.md",
                        "vigil-v1.13.0-linux-x86_64/systemd/vigil.service",
                        "vigil-v1.13.0-linux-x86_64/vigil",
                    ],
                )
                bin_info = tf.getmember("vigil-v1.13.0-linux-x86_64/vigil")
                self.assertEqual(bin_info.mode, 0o755)
                self.assertEqual(bin_info.uid, 0)
                self.assertEqual(bin_info.gid, 0)

            macos_arc = tmp_dir / "macos.tar.gz"
            package_release.create_reproducible_tarball(
                binary_path=fake_bin,
                version="1.13.0",
                platform="macos-arm64",
                output_path=macos_arc,
                root=REPO_ROOT,
                epoch=1760000000,
            )
            with tarfile.open(macos_arc, "r:gz") as tf:
                self.assertEqual(
                    tf.getnames(),
                    [
                        "vigil-v1.13.0-macos-arm64/LICENSE",
                        "vigil-v1.13.0-macos-arm64/README.md",
                        "vigil-v1.13.0-macos-arm64/vigil",
                    ],
                )

    def test_stage_deb_tree_populates_metadata_unit_copyright_and_modes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            fake_bin = tmp_dir / "vigil"
            fake_bin.write_bytes(b"\x7fELF" + b"\x00" * 4096)
            stage_dir = tmp_dir / "stage"

            epoch = 1766707200
            package_release.stage_deb_tree(
                binary_path=fake_bin,
                version="1.13.0",
                arch="arm64",
                stage_dir=stage_dir,
                root=REPO_ROOT,
                epoch=epoch,
            )

            control = (stage_dir / "DEBIAN" / "control").read_text(encoding="utf-8")
            self.assertIn("Package: vigil\n", control)
            self.assertIn("Version: 1.13.0\n", control)
            self.assertIn("Architecture: arm64\n", control)
            self.assertIn("Depends: libc6\n", control)
            self.assertRegex(control, r"(?m)^Installed-Size: [1-9]\d*$")
            self.assertNotIn("{{", control)

            self.assertEqual(
                (stage_dir / "DEBIAN" / "conffiles").read_text(encoding="utf-8"),
                "/etc/default/vigil\n",
            )
            for script in ("postinst", "prerm", "postrm"):
                script_path = stage_dir / "DEBIAN" / script
                raw_bytes = script_path.read_bytes()
                self.assertTrue(raw_bytes.startswith(b"#!/bin/sh\n"))
                self.assertNotIn(b"\r", raw_bytes)
                self.assertEqual(int(script_path.stat().st_mtime), epoch)

            unit_path = stage_dir / "usr" / "lib" / "systemd" / "system" / "vigil.service"
            unit = unit_path.read_text(encoding="utf-8")
            self.assertIn("User=vigil\n", unit)
            self.assertIn("ExecStart=/usr/bin/vigil $VIGIL_ARGS\n", unit)
            self.assertTrue((stage_dir / "usr" / "bin" / "vigil").is_file())
            self.assertTrue((stage_dir / "etc" / "default" / "vigil").is_file())

            copyright_text = (
                stage_dir / "usr" / "share" / "doc" / "vigil" / "copyright"
            ).read_text(encoding="utf-8")
            self.assertIn(
                "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n",
                copyright_text,
            )
            self.assertIn("License: MIT\n", copyright_text)
            self.assertIn("Permission is hereby granted", copyright_text)
            self.assertNotIn("\r", copyright_text)

            if os.name != "nt":
                self.assertEqual(stat.S_IMODE(stage_dir.stat().st_mode), 0o755)
                self.assertEqual(stat.S_IMODE((stage_dir / "DEBIAN").stat().st_mode), 0o755)
                self.assertEqual(
                    stat.S_IMODE((stage_dir / "DEBIAN" / "postinst").stat().st_mode),
                    0o755,
                )
                self.assertEqual(
                    stat.S_IMODE((stage_dir / "DEBIAN" / "control").stat().st_mode),
                    0o644,
                )

            with self.assertRaises(ValueError):
                package_release.stage_deb_tree(
                    binary_path=fake_bin,
                    version="1.13.0",
                    arch="amd64",
                    stage_dir=tmp_dir / "bad-stage",
                    root=REPO_ROOT,
                    depends="libc6\nProvides: evil",
                )

    def test_build_deb_package_invokes_dpkg_deb_with_xz_and_epoch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            fake_bin = tmp_dir / "vigil"
            fake_bin.write_bytes(b"\x7fELF" + b"\x00" * 1024)
            out_deb = tmp_dir / "vigil_1.13.0_amd64.deb"

            captured: dict[str, object] = {}

            def fake_run(cmd: list[str], *, check: bool, env: dict[str, str]) -> None:
                captured["cmd"] = cmd
                captured["check"] = check
                captured["epoch"] = env.get("SOURCE_DATE_EPOCH")
                Path(cmd[-1]).write_bytes(b"!<arch>\nfake-deb")

            with mock.patch("subprocess.run", side_effect=fake_run):
                built = package_release.build_deb_package(
                    binary_path=fake_bin,
                    version="1.13.0",
                    arch="amd64",
                    output_path=out_deb,
                    root=REPO_ROOT,
                    epoch=1766707200,
                )

            self.assertEqual(built, out_deb)
            cmd = captured["cmd"]
            assert isinstance(cmd, list)
            self.assertEqual(cmd[:4], ["dpkg-deb", "-Zxz", "--root-owner-group", "--build"])
            self.assertEqual(cmd[-1], str(out_deb))
            self.assertTrue(captured["check"])
            self.assertEqual(captured["epoch"], "1766707200")

    def test_detect_linux_depends_parses_highest_glibc_version(self) -> None:
        sample = """
Version needs section '.gnu.version_r' contains 2 entries:
  0x0000: Version: 1  File: libc.so.6  Cnt: 4
  0x0010:   Name: GLIBC_2.3.4  Flags: none  Version: 5
  0x0020:   Name: GLIBC_2.39  Flags: none  Version: 4
  0x0030:   Name: GLIBC_2.9  Flags: none  Version: 3
  0x0040:   Name: GLIBC_2.34  Flags: none  Version: 2
"""
        self.assertEqual(package_release.parse_max_glibc_version(sample), "2.39")
        self.assertIsNone(package_release.parse_max_glibc_version("no glibc versions"))

        with tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "vigil"
            fake_bin.write_bytes(b"\x7fELF")
            fake_proc = mock.Mock(returncode=0, stdout=sample)
            with mock.patch("shutil.which", return_value="/usr/bin/readelf"):
                with mock.patch("subprocess.run", return_value=fake_proc):
                    self.assertEqual(
                        package_release.detect_linux_depends(fake_bin),
                        "libc6 (>= 2.39)",
                    )
                    stage_dir = Path(tmp) / "stage-auto"
                    package_release.stage_deb_tree(
                        binary_path=fake_bin,
                        version="1.13.0",
                        arch="amd64",
                        stage_dir=stage_dir,
                        root=REPO_ROOT,
                        depends="auto",
                    )
                    control = (stage_dir / "DEBIAN" / "control").read_text(encoding="utf-8")
                    self.assertIn("Depends: libc6 (>= 2.39)\n", control)

            with mock.patch("shutil.which", return_value=None):
                self.assertEqual(package_release.detect_linux_depends(fake_bin), "libc6")

    def test_parse_sha256sums_handles_bom_crlf_star_comments_and_rejects_traversal(self) -> None:
        h1 = "a" * 64
        h2 = "B" * 64
        content = f"\ufeff# comment line\r\n\r\n{h1}  *vigil.exe\r\n{h2}\tvigil.tar.gz\r\n"
        parsed = package_release.parse_sha256sums(content)
        self.assertEqual(parsed, {"vigil.exe": h1, "vigil.tar.gz": h2.lower()})

        for bad in (
            f"{h1}  ../vigil.exe\n",
            f"{h1}  dir/vigil.exe\n",
            f"{h1}  dir\\vigil.exe\n",
            f"{h1}  ..\n",
            f"short  vigil.exe\n",
            "malformed-line-without-separator\n",
        ):
            with self.assertRaises(ValueError, msg=f"should reject {bad!r}"):
                package_release.parse_sha256sums(bad)

    def test_write_checksums_enforces_required_assets_and_ignores_existing_output(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            (assets_dir / "vigil.exe").write_bytes(b"MZ-test")
            sums_path = assets_dir / "SHA256SUMS.txt"

            with self.assertRaises(RuntimeError):
                package_release.write_checksums(
                    assets_dir=assets_dir,
                    output_path=sums_path,
                    required_assets=["vigil.exe", "missing.tar.gz"],
                )

            first = package_release.write_checksums(
                assets_dir=assets_dir,
                output_path=sums_path,
                required_assets=["vigil.exe"],
            )
            # Re-running with SHA256SUMS.txt already in assets_dir must not hash itself.
            second = package_release.write_checksums(
                assets_dir=assets_dir,
                output_path=sums_path,
                required_assets=["vigil.exe"],
            )
            self.assertEqual(first, second)
            self.assertEqual(list(second.keys()), ["vigil.exe"])

    def test_checksums_and_manifest_rendering_end_to_end(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            assets_dir = tmp_dir / "dist"
            assets_dir.mkdir()

            asset_payloads = {
                "vigil.exe": b"MZ-windows-binary",
                "vigil-v1.13.0-linux-x86_64.tar.gz": b"linux-x64-tar",
                "vigil-v1.13.0-linux-aarch64.tar.gz": b"linux-arm64-tar",
                "vigil-v1.13.0-macos-arm64.tar.gz": b"macos-arm64-tar",
                "vigil-v1.13.0-macos-x86_64.tar.gz": b"macos-x64-tar",
                "vigil_1.13.0_amd64.deb": b"deb-amd64",
                "vigil_1.13.0_arm64.deb": b"deb-arm64",
            }
            for name, payload in asset_payloads.items():
                (assets_dir / name).write_bytes(payload)

            checksums_path = assets_dir / "SHA256SUMS.txt"
            digests = package_release.write_checksums(
                assets_dir=assets_dir,
                output_path=checksums_path,
                required_assets=list(asset_payloads.keys()),
            )
            raw_sums = checksums_path.read_bytes()
            self.assertFalse(raw_sums.startswith(b"\xef\xbb\xbf"))
            self.assertNotIn(b"\r", raw_sums)
            self.assertEqual(len(digests), len(asset_payloads))

            expected_win = hashlib.sha256(asset_payloads["vigil.exe"]).hexdigest()
            self.assertEqual(digests["vigil.exe"], expected_win)

            out_a = tmp_dir / "manifests-a"
            out_b = tmp_dir / "manifests-b"
            outputs = package_release.render_manifests(
                version="1.13.0",
                release_date="2026-12-26",
                checksums_path=checksums_path,
                out_dir=out_a,
                root=REPO_ROOT,
                epoch=1766707200,
            )
            outputs_b = package_release.render_manifests(
                version="1.13.0",
                release_date="2026-12-26",
                checksums_path=checksums_path,
                out_dir=out_b,
                root=REPO_ROOT,
                epoch=1766707200,
            )
            # WinGet zip bundle must be byte-for-byte deterministic.
            self.assertEqual(
                outputs["winget_zip"].read_bytes(),
                outputs_b["winget_zip"].read_bytes(),
            )

            # Scoop manifest checks
            scoop = json.loads(outputs["scoop"].read_text(encoding="utf-8"))
            self.assertEqual(scoop["version"], "1.13.0")
            self.assertEqual(scoop["architecture"]["64bit"]["hash"], expected_win)
            self.assertEqual(
                scoop["architecture"]["64bit"]["url"],
                "https://github.com/versyxdigital/vigil/releases/download/v1.13.0/vigil.exe",
            )
            self.assertEqual(scoop["checkver"], "github")
            self.assertIn("$sha256", scoop["autoupdate"]["architecture"]["64bit"]["hash"]["regex"])

            # Homebrew formula checks
            formula = outputs["homebrew"].read_text(encoding="utf-8")
            self.assertIn("class Vigil < Formula\n", formula)
            self.assertIn('version "1.13.0"', formula)
            self.assertIn(digests["vigil-v1.13.0-macos-arm64.tar.gz"], formula)
            self.assertIn(digests["vigil-v1.13.0-macos-x86_64.tar.gz"], formula)
            self.assertIn(digests["vigil-v1.13.0-linux-x86_64.tar.gz"], formula)
            self.assertIn(digests["vigil-v1.13.0-linux-aarch64.tar.gz"], formula)
            self.assertNotIn("{{", formula)

            # WinGet manifests & zip checks
            version_yaml = outputs["winget:VersyxDigital.Vigil.yaml"].read_text(encoding="utf-8")
            self.assertIn("PackageIdentifier: VersyxDigital.Vigil\n", version_yaml)
            self.assertIn("PackageVersion: 1.13.0\n", version_yaml)
            self.assertIn("ManifestType: version\n", version_yaml)
            self.assertNotIn("{{", version_yaml)

            locale_yaml = outputs["winget:VersyxDigital.Vigil.locale.en-US.yaml"].read_text(
                encoding="utf-8"
            )
            self.assertIn("PackageLocale: en-US\n", locale_yaml)
            self.assertIn("License: MIT\n", locale_yaml)
            self.assertIn(
                "ReleaseNotesUrl: https://github.com/versyxdigital/vigil/releases/tag/v1.13.0\n",
                locale_yaml,
            )
            self.assertNotIn("{{", locale_yaml)

            installer_yaml = outputs["winget:VersyxDigital.Vigil.installer.yaml"].read_text(
                encoding="utf-8"
            )
            self.assertIn(f"InstallerSha256: {expected_win.upper()}\n", installer_yaml)
            self.assertIn("ReleaseDate: 2026-12-26\n", installer_yaml)
            self.assertIn("InstallerType: portable\n", installer_yaml)
            self.assertNotIn("{{", installer_yaml)

            with zipfile.ZipFile(outputs["winget_zip"], "r") as zf:
                self.assertEqual(
                    zf.namelist(),
                    [
                        "manifests/v/VersyxDigital/Vigil/1.13.0/VersyxDigital.Vigil.installer.yaml",
                        "manifests/v/VersyxDigital/Vigil/1.13.0/VersyxDigital.Vigil.locale.en-US.yaml",
                        "manifests/v/VersyxDigital/Vigil/1.13.0/VersyxDigital.Vigil.yaml",
                    ],
                )

            # require_debs=False succeeds when .deb hashes are omitted.
            no_deb_sums = tmp_dir / "SHA256SUMS-no-debs.txt"
            no_deb_lines = [
                f"{digests[name]}  {name}"
                for name in sorted(asset_payloads)
                if not name.endswith(".deb")
            ]
            no_deb_sums.write_text("\n".join(no_deb_lines) + "\n", encoding="utf-8")
            no_deb_outputs = package_release.render_manifests(
                version="1.13.0",
                release_date="2026-12-26",
                checksums_path=no_deb_sums,
                out_dir=tmp_dir / "manifests-no-debs",
                root=REPO_ROOT,
                epoch=1766707200,
                require_debs=False,
            )
            self.assertTrue(no_deb_outputs["scoop"].is_file())

    def test_render_manifests_fails_closed_on_missing_or_conflicting_hashes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            partial_sums = tmp_dir / "SHA256SUMS.txt"
            partial_sums.write_text(f"{'a' * 64}  vigil.exe\n", encoding="utf-8")

            with self.assertRaises(RuntimeError):
                package_release.render_manifests(
                    version="1.13.0",
                    release_date="2026-12-26",
                    checksums_path=partial_sums,
                    out_dir=tmp_dir / "out",
                    root=REPO_ROOT,
                    epoch=1766707200,
                )

            conflict_sums = f"{'a' * 64}  vigil.exe\n{'b' * 64}  vigil.exe\n"
            with self.assertRaises(ValueError):
                package_release.parse_sha256sums(conflict_sums)

    def test_release_notes_header_mentions_all_platforms_and_tap_instructions(self) -> None:
        header = package_release.build_release_notes_header("1.13.0")
        for token in (
            "vigil.exe",
            "vigil.json",
            "vigil-v1.13.0-winget.zip",
            "vigil.rb",
            "brew tap-new",
            "vigil-v1.13.0-macos-arm64.tar.gz",
            "vigil-v1.13.0-macos-x86_64.tar.gz",
            "vigil_1.13.0_amd64.deb",
            "vigil_1.13.0_arm64.deb",
            "vigil-v1.13.0-linux-x86_64.tar.gz",
            "vigil-v1.13.0-linux-aarch64.tar.gz",
            "SHA256SUMS.txt",
        ):
            self.assertIn(token, header)
        self.assertNotIn("brew install ./vigil.rb", header)

    def test_smoke_test_validators_and_regex_enforce_contracts(self) -> None:
        smoke_test.validate_version_output("vigil 1.13.0", "1.13.0")
        smoke_test.validate_version_output("vigil 1.13.0", "v1.13.0")
        with self.assertRaises(AssertionError):
            smoke_test.validate_version_output("vigil 1.13.0", "1.1")
        with self.assertRaises(AssertionError):
            smoke_test.validate_version_output("", "")

        match = smoke_test.INDEX_ASSET_RE.search(
            '<script type="module" src="/assets/index-AbC123.js"></script>'
        )
        self.assertIsNotNone(match)
        assert match is not None
        self.assertEqual(match.group(1), "/assets/index-AbC123.js")
        self.assertIsNone(smoke_test.INDEX_ASSET_RE.search("<div id=\"app\"></div>"))

        def make_valid() -> dict:
            return {
                "cpu": {"name": "Test CPU"},
                "gpu": None,
                "mem": {"total": 16.0, "type": "DDR5", "manufacturer": ""},
                "disk": {"total": 500.0},
                "disks": [{"mountpoint": "/"}],
                "disk_io": {},
                "network": {},
                "user": "tester",
                "platform": {"distro": "Ubuntu 24.04"},
                "processes": [{"name": "vigil"}],
                "processes_metric": "rss",
                "processes_by_cpu": [{"name": "vigil"}],
                "usage_thresholds": {},
                "temp_thresholds": {},
            }

        smoke_test.validate_system_payload(make_valid())

        mutations = [
            lambda d: d.pop("temp_thresholds"),
            lambda d: d["mem"].update(total=0),
            lambda d: d["mem"].pop("manufacturer"),
            lambda d: d["cpu"].pop("name"),
            lambda d: d["disk"].update(total=0),
            lambda d: d.update(disks=[]),
            lambda d: d.update(processes=[]),
            lambda d: d["platform"].update(distro=""),
        ]
        for mutate in mutations:
            broken = make_valid()
            mutate(broken)
            with self.assertRaises(AssertionError):
                smoke_test.validate_system_payload(broken)


if __name__ == "__main__":
    unittest.main()
