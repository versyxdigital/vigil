/**
 * Privacy-safe diagnostics export builders (Markdown & JSON) for the web
 * dashboard. Mirrors the Rust builder in ``src/diagnostics.rs`` and omits
 * credentials, API tokens, webhook URLs and webhook authorisation headers.
 */
import type { SystemResponse, RealtimeSystemResponse } from "@/interfaces/SystemResponse";
import type { ServiceState } from "@/composables/useProbes";
import type { Incident } from "@/composables/useEvents";
import { APP_VERSION } from "@/version";

export interface DiagnosticsInput {
  system: SystemResponse;
  realtime?: RealtimeSystemResponse | null;
  live?: boolean;
  probes?: ServiceState[];
  incidents?: Incident[];
  version?: string;
  generatedAt?: string;
}

function orDash(value: string | null | undefined): string {
  const trimmed = (value ?? "").trim();
  return trimmed ? trimmed : "–";
}

function formatRate(bytesPerSec: number | null | undefined): string {
  const v = typeof bytesPerSec === "number" && Number.isFinite(bytesPerSec) ? Math.max(0, bytesPerSec) : 0;
  if (v < 1024) return `${Math.round(v)} B/s`;
  if (v < 1024 ** 2) return `${(v / 1024).toFixed(1)} KiB/s`;
  if (v < 1024 ** 3) return `${(v / 1024 ** 2).toFixed(1)} MiB/s`;
  return `${(v / 1024 ** 3).toFixed(2)} GiB/s`;
}

function num(value: number | null | undefined, digits = 1): string {
  return typeof value === "number" && Number.isFinite(value) ? value.toFixed(digits) : "0.0";
}

function pickLive<T>(live: boolean | undefined, rt: T | null | undefined, stat: T): T {
  return live && rt !== undefined && rt !== null ? rt : stat;
}

function formatOfflineProbeReason(p: ServiceState): string {
  const expected = p.expectedStatus?.trim() || null;
  const err = p.error?.trim() || null;
  const isMismatchMarker = Boolean(expected && err && err === `expected ${expected}`);
  if (err && !isMismatchMarker) return err;
  if (p.statusCode != null && expected) {
    return `HTTP ${p.statusCode}, expected ${expected}`;
  }
  if (p.statusCode != null) return `HTTP ${p.statusCode}`;
  return err ?? "unreachable";
}

/** Builds a clean, privacy-safe Markdown diagnostics summary for bug reports. */
export function buildDiagnosticsMarkdown(input: DiagnosticsInput): string {
  const { system, realtime, live, probes = [], incidents = [] } = input;
  const version = input.version || APP_VERSION;
  const cpu = pickLive(live, realtime?.cpu, system.cpu);
  const mem = pickLive(live, realtime?.mem, system.mem);
  const gpus =
    live && realtime?.gpus && realtime.gpus.length > 0
      ? realtime.gpus
      : system.gpus && system.gpus.length > 0
        ? system.gpus
        : pickLive(live, realtime?.gpu, system.gpu)
          ? [pickLive(live, realtime?.gpu, system.gpu)!]
          : [];
  const disks =
    live && realtime?.disks && realtime.disks.length > 0 ? realtime.disks : (system.disks ?? []);
  const net = pickLive(live, realtime?.network, system.network);
  const dio = pickLive(live, realtime?.disk_io, system.disk_io);
  const battery = live && realtime?.battery !== undefined ? realtime.battery : system.battery;
  const uptime = (live && realtime?.uptime) || system.platform?.uptime;
  const procsCpu =
    (live && realtime?.processes_by_cpu?.length ? realtime.processes_by_cpu : system.processes_by_cpu) ?? [];

  const lines: string[] = [];
  lines.push(`# Vigil Diagnostics Report (v${version})`);
  lines.push("");
  lines.push("## System");
  lines.push(
    `- **OS:** ${orDash(system.platform?.distro)} (kernel ${orDash(system.platform?.kernel)})`,
  );
  lines.push(`- **Uptime:** ${orDash(uptime)}`);
  if (input.generatedAt) {
    lines.push(`- **Captured:** ${input.generatedAt}`);
  }

  lines.push("");
  lines.push("## Hardware");
  const cpuTemp =
    cpu?.temp && Number.isFinite(cpu.temp) && cpu.temp > 0
      ? ` · ${Math.round(cpu.temp)} °C${cpu.temp_source ? ` (${cpu.temp_source})` : ""}`
      : "";
  const cpuFreq =
    cpu?.freq && Number.isFinite(cpu.freq) && cpu.freq > 0
      ? ` · ${(cpu.freq / 1000).toFixed(2)} GHz`
      : "";
  const cpuCoresLabel =
    cpu?.physical_cores && cpu.physical_cores > 0 && cpu.physical_cores < (cpu?.cores ?? 0)
      ? `${cpu.physical_cores}C / ${cpu.cores}T`
      : `${cpu?.cores ?? 0} cores`;
  lines.push(
    `- **CPU:** ${orDash(cpu?.name)} (${cpuCoresLabel}) — ${num(cpu?.usage)}%${cpuFreq}${cpuTemp}`,
  );

  gpus.forEach((gpu, idx) => {
    const label = gpus.length > 1 ? `GPU ${idx + 1}` : "GPU";
    const temp =
      gpu.temp && Number.isFinite(gpu.temp) && gpu.temp > 0 ? ` · ${Math.round(gpu.temp)} °C` : "";
    const power =
      typeof gpu.power_watts === "number" && Number.isFinite(gpu.power_watts) && gpu.power_watts > 0
        ? ` · ${Math.round(gpu.power_watts)} W`
        : "";
    const fan =
      typeof gpu.fan_rpm === "number" && Number.isFinite(gpu.fan_rpm) && gpu.fan_rpm > 0
        ? ` · ${Math.round(gpu.fan_rpm)} RPM`
        : "";
    lines.push(
      `- **${label}:** ${orDash(gpu.name)} — ${num(gpu.usage)}% · ${num(gpu.mem?.used)} / ${num(gpu.mem?.total)} GiB${temp}${power}${fan}`,
    );
  });

  const swap =
    mem?.swap_total && Number.isFinite(mem.swap_total) && mem.swap_total > 0
      ? ` (swap ${num(mem.swap_used)} / ${num(mem.swap_total)} GiB)`
      : "";
  let memMeta = "";
  if (mem?.type) {
    memMeta += ` · ${mem.type}${mem.speed_mts && mem.speed_mts > 0 ? `-${Math.round(mem.speed_mts)}` : ""}`;
  }
  if (mem?.slots_used != null && mem?.slots_total && mem.slots_total > 0) {
    memMeta += ` · ${mem.slots_used}/${mem.slots_total} slots`;
  }
  lines.push(`- **Memory:** ${num(mem?.percent)}% (${num(mem?.used)} / ${num(mem?.total)} GiB)${memMeta}${swap}`);

  if (battery) {
    const ac = battery.ac_plugged ? "AC" : "Battery";
    lines.push(`- **Battery:** ${Math.round(battery.percent)}% (${battery.state}, ${ac})`);
  }

  lines.push(
    `- **Network:** ↓ ${formatRate(net?.rx_bytes_per_sec)} · ↑ ${formatRate(net?.tx_bytes_per_sec)}`,
  );
  const dioBusy =
    typeof dio?.busy_percent === "number" && Number.isFinite(dio.busy_percent) && dio.busy_percent >= 1
      ? ` · ${Math.round(dio.busy_percent)}% busy`
      : "";
  const dioAwait =
    typeof dio?.avg_await_ms === "number" && Number.isFinite(dio.avg_await_ms) && dio.avg_await_ms > 0
      ? ` · ${dio.avg_await_ms.toFixed(1)} ms await`
      : "";
  lines.push(
    `- **Disk I/O:** R ${formatRate(dio?.read_bytes_per_sec)} · W ${formatRate(dio?.write_bytes_per_sec)}${dioBusy}${dioAwait}`,
  );

  const visibleDisks = disks.filter(
    (d) => Number.isFinite(d.total) && d.total > 0 && !d.device.startsWith("/dev/loop"),
  );
  if (visibleDisks.length > 0) {
    lines.push("");
    lines.push("## Storage");
    for (const d of visibleDisks) {
      const temp =
        typeof d.temp === "number" && Number.isFinite(d.temp) && d.temp > 0
          ? ` · ${Math.round(d.temp)} °C`
          : "";
      lines.push(
        `- **${d.mountpoint}** (${d.device}) — ${num(d.percent)}% (${num(d.used)} / ${num(d.total)} GiB)${temp}`,
      );
    }
  }

  if (probes.length > 0) {
    lines.push("");
    lines.push("## Service Checks");
    for (const p of probes) {
      const status =
        p.status === "offline"
          ? `DOWN (${formatOfflineProbeReason(p)})`
          : `OK (${p.latency ?? 0} ms)`;
      const tls = p.tlsExpiryDays != null ? ` · TLS ${p.tlsExpiryDays}d` : "";
      const up = p.uptimePercent != null ? ` · ${p.uptimePercent.toFixed(1)}% uptime` : "";
      lines.push(`- **${p.name}** — ${status}${tls}${up}`);
    }
  }

  if (incidents.length > 0) {
    lines.push("");
    lines.push("## Recent Incidents");
    for (const ev of incidents.slice(0, 10)) {
      lines.push(`- [${ev.active ? "ACTIVE" : "RESOLVED"}] ${ev.message}`);
    }
  }

  if (procsCpu.length > 0) {
    lines.push("");
    lines.push("## Top Processes (CPU)");
    const cores = Math.max(1, cpu?.cores || 1);
    for (const p of procsCpu.slice(0, 5)) {
      const pct = typeof p.cpu === "number" && Number.isFinite(p.cpu) ? (p.cpu / cores).toFixed(1) : "0.0";
      const memMib = typeof p.mem === "number" && Number.isFinite(p.mem) ? Math.round(p.mem) : 0;
      lines.push(`- **${p.name}** — ${pct}% CPU · ${memMib} MiB`);
    }
  }

  return lines.join("\n") + "\n";
}

/** Strips credentials, query strings and fragments from probe URLs so JSON
 *  diagnostics exports never leak embedded API keys or tokens. */
function sanitiseProbeUrl(raw: string): string {
  if (/^tcp:\/\//i.test(raw)) return raw;
  try {
    const parsed = new URL(raw);
    return `${parsed.protocol}//${parsed.host}${parsed.pathname}`;
  } catch {
    return raw.split(/[?#]/)[0] ?? raw;
  }
}

/** Builds a structured, privacy-safe JSON diagnostics payload for download. */
export function buildDiagnosticsJson(input: DiagnosticsInput): Record<string, unknown> {
  const { system, realtime, live, probes = [], incidents = [] } = input;
  return {
    version: input.version || APP_VERSION,
    captured_at: input.generatedAt || new Date().toISOString(),
    platform: system.platform,
    cpu: pickLive(live, realtime?.cpu, system.cpu),
    gpus:
      live && realtime?.gpus?.length
        ? realtime.gpus
        : system.gpus?.length
          ? system.gpus
          : pickLive(live, realtime?.gpu, system.gpu)
            ? [pickLive(live, realtime?.gpu, system.gpu)]
            : [],
    mem: pickLive(live, realtime?.mem, system.mem),
    battery: live && realtime?.battery !== undefined ? realtime.battery : (system.battery ?? null),
    pressure: live && realtime?.pressure !== undefined ? realtime.pressure : (system.pressure ?? null),
    network: pickLive(live, realtime?.network, system.network),
    disk_io: pickLive(live, realtime?.disk_io, system.disk_io),
    disks:
      (live && realtime?.disks?.length ? realtime.disks : (system.disks ?? [])).filter(
        (d) => Number.isFinite(d.total) && d.total > 0 && !d.device.startsWith("/dev/loop"),
      ),
    probes: probes.map((p) => ({
      name: p.name,
      url: sanitiseProbeUrl(p.url),
      status: p.status,
      status_code: p.statusCode,
      ...(p.expectedStatus ? { expected_status: p.expectedStatus } : {}),
      latency_ms: p.latency,
      error: p.error,
      tls_expiry_days: p.tlsExpiryDays ?? null,
      uptime_percent: p.uptimePercent ?? null,
    })),
    incidents: incidents.slice(0, 20).map((ev) => ({
      id: ev.id,
      metric: ev.metric,
      target: ev.target,
      severity: ev.severity,
      active: ev.active,
      message: ev.message,
      started_ms: ev.started_ms,
      resolved_ms: ev.resolved_ms,
    })),
  };
}
