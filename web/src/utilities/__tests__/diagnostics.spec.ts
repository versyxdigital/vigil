import { describe, expect, it } from "vitest";
import { buildDiagnosticsJson, buildDiagnosticsMarkdown } from "../diagnostics";
import type { SystemResponse } from "@/interfaces/SystemResponse";

const sampleSystem: SystemResponse = {
  platform: {
    distro: "Ubuntu 24.04 LTS",
    kernel: "6.8.0-45-generic",
    uptime: "3d 2h",
  },
  user: "chris",
  cpu: {
    name: "AMD Ryzen 9 7950X",
    cores: 32,
    usage: 18.4,
    temp: 54.0,
    freq: 4500,
  },
  gpu: {
    name: "NVIDIA RTX 4080",
    usage: 22.0,
    temp: 49.0,
    mem: { total: 16, used: 3.5, free: 12.5, percent: 21.9 },
  },
  mem: {
    total: 64,
    used: 24.5,
    free: 39.5,
    percent: 38.3,
    swap_total: 8,
    swap_used: 0.5,
    swap_percent: 6.3,
  },
  disk: { total: 1000, used: 420, free: 580, percent: 42 },
  disks: [
    {
      device: "/dev/nvme0n1p2",
      mountpoint: "/",
      fstype: "ext4",
      total: 1000,
      used: 420,
      free: 580,
      percent: 42,
      temp: 39,
    },
    {
      device: "/dev/loop0",
      mountpoint: "/snap/core",
      fstype: "squashfs",
      total: 0.1,
      used: 0.1,
      free: 0,
      percent: 100,
    },
  ],
  disk_io: {
    read_bytes_per_sec: 1024 * 512,
    write_bytes_per_sec: 1024 * 1024 * 2,
    read_iops: 20,
    write_iops: 45,
  },
  network: {
    rx_bytes_per_sec: 1024 * 1024 * 5,
    tx_bytes_per_sec: 1024 * 256,
  },
  battery: {
    percent: 87,
    state: "charging",
    ac_plugged: true,
    time_remaining_mins: undefined,
  },
  processes: [],
  processes_by_cpu: [{ pid: 42, username: "chris", name: "rustc", mem: 1200, cpu: 320 }],
};

describe("diagnostics export builders", () => {
  it("renders a concise Markdown summary and filters snap loop mounts", () => {
    const md = buildDiagnosticsMarkdown({
      system: sampleSystem,
      version: "1.2.0",
      generatedAt: "2026-12-20T03:00:00.000Z",
      probes: [
        {
          name: "API",
          url: "https://api.example",
          status: "online",
          latency: 28,
          statusCode: 200,
          expectedStatus: null,
          error: null,
          checkedAt: 1000,
          tlsExpiryDays: 42,
          uptimePercent: 99.8,
          historyMs: [28],
        },
        {
          name: "Health",
          url: "https://health.example",
          status: "offline",
          latency: 35,
          statusCode: 302,
          expectedStatus: "200",
          error: "expected 200",
          checkedAt: 1000,
          tlsExpiryDays: null,
          uptimePercent: 90.0,
          historyMs: [null],
        },
        {
          name: "Loop",
          url: "https://loop.example",
          status: "offline",
          latency: 90,
          statusCode: 302,
          expectedStatus: "302",
          error: "too many redirects",
          checkedAt: 1000,
          tlsExpiryDays: null,
          uptimePercent: 0.0,
          historyMs: [null],
        },
        {
          name: "Timeout",
          url: "https://slow.example",
          status: "offline",
          latency: null,
          statusCode: null,
          expectedStatus: "200",
          error: "operation timed out",
          checkedAt: 1000,
          tlsExpiryDays: null,
          uptimePercent: 0.0,
          historyMs: [null],
        },
        {
          name: "DB",
          url: "tcp://127.0.0.1:5432",
          status: "offline",
          latency: null,
          statusCode: null,
          expectedStatus: null,
          error: "connection refused",
          checkedAt: 1000,
          tlsExpiryDays: null,
          uptimePercent: 50.0,
          historyMs: [null],
        },
      ],
      incidents: [
        {
          id: 1,
          metric: "cpu",
          target: "",
          severity: "warning",
          active: true,
          started_ms: 1000,
          resolved_ms: null,
          peak: 86,
          threshold: 80,
          unit: "%",
          message: "CPU usage at 86%",
          top_processes: [],
        },
      ],
    });

    expect(md).toContain("# Vigil Diagnostics Report (v1.2.0)");
    expect(md).toContain("Ubuntu 24.04 LTS");
    expect(md).toContain("AMD Ryzen 9 7950X");
    expect(md).toContain("swap 0.5 / 8.0 GiB");
    expect(md).toContain("Battery:** 87% (charging, AC)");
    expect(md).toContain("/dev/nvme0n1p2");
    expect(md).toContain("39 °C");
    expect(md).not.toContain("/dev/loop0");
    expect(md).toContain("**API** — OK (28 ms) · TLS 42d · 99.8% uptime");
    expect(md).toContain("**Health** — DOWN (HTTP 302, expected 200) · 90.0% uptime");
    expect(md).toContain("**Loop** — DOWN (too many redirects) · 0.0% uptime");
    expect(md).toContain("**Timeout** — DOWN (operation timed out) · 0.0% uptime");
    expect(md).toContain("**DB** — DOWN (connection refused)");
    expect(md).toContain("[ACTIVE] CPU usage at 86%");
    expect(md).toContain("**rustc** — 10.0% CPU · 1200 MiB");
  });

  it("builds a clean JSON diagnostics object without loop mounts or probe URL secrets", () => {
    const json = buildDiagnosticsJson({
      system: sampleSystem,
      version: "1.2.0",
      generatedAt: "2026-12-20T03:00:00.000Z",
      probes: [
        {
          name: "API",
          url: "https://user:pass@api.example:8443/health?token=secret#frag",
          status: "online",
          latency: 20,
          statusCode: 200,
          expectedStatus: "200, 204",
          error: null,
          checkedAt: 1000,
          tlsExpiryDays: 30,
          uptimePercent: 100,
          historyMs: [20],
        },
      ],
    });

    expect(json.version).toBe("1.2.0");
    expect((json.disks as Array<{ device: string }>).map((d) => d.device)).toEqual([
      "/dev/nvme0n1p2",
    ]);
    expect((json.gpus as Array<{ name: string }>)[0].name).toBe("NVIDIA RTX 4080");
    expect((json.probes as Array<{ url: string; expected_status?: string }>)[0].url).toBe(
      "https://api.example:8443/health",
    );
    expect(
      (json.probes as Array<{ url: string; expected_status?: string }>)[0].expected_status,
    ).toBe("200, 204");
  });
});
