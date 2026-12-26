#!/usr/bin/env python3
"""Cross-platform smoke test for a compiled Vigil release binary."""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

REQUIRED_SYSTEM_KEYS = (
    "cpu",
    "gpu",
    "mem",
    "disk",
    "disks",
    "disk_io",
    "network",
    "user",
    "platform",
    "processes",
    "processes_metric",
    "processes_by_cpu",
    "usage_thresholds",
    "temp_thresholds",
)
INDEX_ASSET_RE = re.compile(r'(/assets/index-[^"]+\.js)')
_NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_request(
    url: str,
    method: str = "GET",
    timeout: float = 5.0,
) -> tuple[int, bytes]:
    req = urllib.request.Request(url, method=method)
    try:
        with _NO_PROXY_OPENER.open(req, timeout=timeout) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as err:
        body = err.read() if err.fp is not None else b""
        return err.code, body


def validate_version_output(version_out: str, expected_version: str) -> None:
    cleaned = version_out.strip()
    if not cleaned:
        raise AssertionError("--version produced empty output")
    if expected_version:
        normalised = expected_version.strip().lstrip("vV")
        expected_line = f"vigil {normalised}"
        if cleaned != expected_line:
            raise AssertionError(
                f"--version output {cleaned!r} did not match expected {expected_line!r}"
            )


def validate_system_payload(system: dict) -> None:
    for key in REQUIRED_SYSTEM_KEYS:
        if key not in system:
            raise AssertionError(f"/system missing key {key!r}")
    if system["mem"].get("total", 0) <= 0:
        raise AssertionError("/system mem.total <= 0")
    if "name" not in system["cpu"]:
        raise AssertionError("/system cpu missing 'name'")
    if "type" not in system["mem"] or "manufacturer" not in system["mem"]:
        raise AssertionError("/system mem missing 'type' or 'manufacturer'")
    if system["disk"].get("total", 0) <= 0:
        raise AssertionError("/system disk.total <= 0")
    if not system["disks"]:
        raise AssertionError("/system disks is empty")
    if not system["processes"]:
        raise AssertionError("/system processes is empty")
    if not system["platform"].get("distro"):
        raise AssertionError("/system platform.distro is empty")


def _stop_process(proc: subprocess.Popen[bytes] | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def run_smoke_test(
    binary: Path,
    port: int = 4599,
    expected_version: str = "",
    timeout_secs: float = 30.0,
) -> None:
    if not binary.is_file():
        raise FileNotFoundError(f"Expected release binary missing: {binary}")

    # 1. Verify --version output cleanly before launching server.
    ver_proc = subprocess.run(
        [str(binary), "--version"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=10,
        check=True,
    )
    version_out = ver_proc.stdout.strip()
    validate_version_output(version_out, expected_version)

    base = f"http://127.0.0.1:{port}"
    isolated_home = Path(tempfile.mkdtemp(prefix="vigil-smoke-home-"))
    env = os.environ.copy()
    env["VIGIL_DISABLE_STARTUP_UPDATE_CHECK"] = "1"
    # Isolate HOME on Unix so local smoke tests never read or clobber ~/.vigil.
    if os.name != "nt":
        env["HOME"] = str(isolated_home)

    log_path = isolated_home / "smoke.log"
    proc: subprocess.Popen[bytes] | None = None
    try:
        with log_path.open("wb") as log_fh:
            proc = subprocess.Popen(
                [
                    str(binary),
                    "--foreground",
                    "--address",
                    "127.0.0.1",
                    "--port",
                    str(port),
                ],
                stdout=log_fh,
                stderr=subprocess.STDOUT,
                env=env,
            )

        deadline = time.monotonic() + timeout_secs
        ready = False
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(f"Vigil exited early with code {proc.returncode}")
            try:
                status, body = http_request(f"{base}/healthz", timeout=2.0)
                if status == 200 and json.loads(body).get("status") == "ok":
                    ready = True
                    break
            except Exception:
                pass
            time.sleep(0.5)

        if not ready:
            raise TimeoutError(f"Vigil did not become ready on port {port} within {timeout_secs}s")

        # Allow one post-seed sampler tick so rates/history populate cleanly.
        time.sleep(2.0)

        status, body = http_request(f"{base}/healthz")
        if status != 200 or json.loads(body).get("status") != "ok":
            raise AssertionError(f"/healthz returned HTTP {status}: {body!r}")

        status, body = http_request(f"{base}/system")
        if status != 200:
            raise AssertionError(f"/system returned HTTP {status}")
        system = json.loads(body)
        validate_system_payload(system)

        status, body = http_request(f"{base}/network")
        if status != 200:
            raise AssertionError(f"/network returned HTTP {status}")
        network = json.loads(body)
        if not network.get("interfaces"):
            raise AssertionError("/network interfaces is empty")

        status, body = http_request(f"{base}/history?points=10")
        if status != 200 or "points" not in json.loads(body):
            raise AssertionError(f"/history returned HTTP {status}")

        status, body = http_request(f"{base}/events")
        if status != 200 or "events" not in json.loads(body):
            raise AssertionError(f"/events returned HTTP {status}")

        status, body = http_request(f"{base}/metrics")
        metrics_text = body.decode("utf-8", errors="replace")
        if status != 200 or "vigil_cpu_usage_percent" not in metrics_text:
            raise AssertionError(f"/metrics returned unexpected response (HTTP {status})")

        status, body = http_request(f"{base}/worker", method="POST")
        if status != 200:
            raise AssertionError(f"POST /worker returned HTTP {status}")
        worker = json.loads(body)
        if not worker.get("id") or not str(worker.get("url", "")).startswith("ws://"):
            raise AssertionError(f"POST /worker returned invalid payload: {worker!r}")

        status, body = http_request(f"{base}/")
        html = body.decode("utf-8", errors="replace")
        if status != 200 or '<div id="app">' not in html:
            raise AssertionError(f"GET / missing #app mount (HTTP {status})")
        match = INDEX_ASSET_RE.search(html)
        if not match:
            raise AssertionError("Could not locate fingerprinted /assets/index-*.js in GET /")
        asset_status, _ = http_request(f"{base}{match.group(1)}")
        if asset_status != 200:
            raise AssertionError(f"Dashboard asset {match.group(1)} returned HTTP {asset_status}")

        control_status, _ = http_request(f"{base}/control/status")
        if control_status != 404:
            raise AssertionError(
                f"/control/status on public listener returned HTTP {control_status} (expected 404)"
            )

        print(f"Release binary smoke test passed ({version_out})!")
    except Exception:
        # Stop process before reading captured output so buffered logs flush.
        _stop_process(proc)
        if log_path.is_file():
            captured = log_path.read_text(encoding="utf-8", errors="replace").strip()
            if captured:
                print("--- Vigil smoke-test output ---", file=sys.stderr)
                print(captured, file=sys.stderr)
                print("--- end output ---", file=sys.stderr)
        raise
    finally:
        _stop_process(proc)
        shutil.rmtree(isolated_home, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="Smoke-test a compiled Vigil release binary.")
    parser.add_argument("--binary", required=True, help="Path to compiled vigil binary.")
    parser.add_argument("--port", type=int, default=4599, help="Local TCP port for smoke test.")
    parser.add_argument("--expected-version", default="", help="Optional exact version to assert.")
    parser.add_argument("--timeout", type=float, default=30.0, help="Readiness timeout in seconds.")
    args = parser.parse_args()
    try:
        run_smoke_test(
            binary=Path(args.binary).resolve(),
            port=args.port,
            expected_version=args.expected_version,
            timeout_secs=args.timeout,
        )
        return 0
    except Exception as exc:  # noqa: BLE001 - clean CLI diagnostics
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
