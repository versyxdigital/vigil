<script setup lang="ts">
import { computed } from "vue";
import type {
  BatteryInformation,
  PlatformInformation,
  PressureInformation,
} from "@/interfaces/SystemInformation";
import { formatMinutes } from "@/utilities/hardware";

const props = defineProps<{
  detail: PlatformInformation;
  uptime?: string | null;
  battery?: BatteryInformation | null;
  pressure?: PressureInformation | null;
}>();

const platformLogo = computed(() => {
  const isWindows = /windows/i.test(props.detail?.distro ?? "");
  const file = isWindows ? "windows.png" : "linux.png";
  return `${import.meta.env.BASE_URL}images/${file}`;
});

const batterySummary = computed(() => {
  const b = props.battery;
  if (!b || !Number.isFinite(b.percent)) return null;
  const pct = Math.round(Math.min(100, Math.max(0, b.percent)));
  const state =
    b.state === "charging"
      ? "Charging"
      : b.state === "discharging"
        ? "Battery"
        : b.state === "full"
          ? "Full"
          : b.state === "plugged"
            ? "AC"
            : b.ac_plugged
              ? "AC"
              : "Battery";
  const eta = b.time_remaining_mins && b.time_remaining_mins > 0 ? ` · ${formatMinutes(b.time_remaining_mins)}` : "";
  const tone = !b.ac_plugged && pct <= 10
    ? "var(--status-crit)"
    : !b.ac_plugged && pct <= 20
      ? "var(--status-warn)"
      : b.state === "charging" || b.state === "full"
        ? "var(--status-ok)"
        : undefined;
  return { text: `${pct}% · ${state}${eta}`, tone };
});

const pressureSummary = computed(() => {
  const p = props.pressure;
  if (!p) return null;
  const peak = Math.max(p.cpu_some_avg10, p.mem_some_avg10, p.io_some_avg10);
  // Values below 0.05 round to 0.0% at one decimal place — hide until visible.
  if (!Number.isFinite(peak) || peak < 0.05) return null;
  const tone = peak >= 20 ? "var(--status-crit)" : peak >= 5 ? "var(--status-warn)" : undefined;
  return {
    text: `CPU ${p.cpu_some_avg10.toFixed(1)}% · MEM ${p.mem_some_avg10.toFixed(1)}% · IO ${p.io_some_avg10.toFixed(1)}%`,
    title: `Linux PSI (10s avg) — full stalls: MEM ${p.mem_full_avg10.toFixed(1)}%, IO ${p.io_full_avg10.toFixed(1)}%`,
    tone,
  };
});
</script>

<template>
  <div class="metric-block">
    <div class="distro-row">
      <img
        class="platform-logo"
        :src="platformLogo"
        :alt="detail.distro || 'platform'"
      />
      <div class="distro" :title="detail.distro">{{ detail.distro || "—" }}</div>
    </div>
    <div class="metric-label">SYSTEM</div>
  </div>
  <div class="metric-rows">
    <div class="metric-row">
      <span class="row-label">KERNEL</span>
      <span class="row-value mono">{{ detail.kernel || "—" }}</span>
    </div>
    <div class="metric-row">
      <span class="row-label">UPTIME</span>
      <span class="row-value">{{ uptime ?? detail.uptime ?? "—" }}</span>
    </div>
    <div v-if="batterySummary" class="metric-row">
      <span class="row-label">POWER</span>
      <span class="row-value mono" :style="batterySummary.tone ? { color: batterySummary.tone } : undefined">{{ batterySummary.text }}</span>
    </div>
    <div v-if="pressureSummary" class="metric-row" :title="pressureSummary.title">
      <span class="row-label">PSI</span>
      <span class="row-value mono" :style="pressureSummary.tone ? { color: pressureSummary.tone } : undefined">{{ pressureSummary.text }}</span>
    </div>
  </div>
</template>

<style scoped>
.metric-block { margin-bottom: 0.65rem; }
.distro-row {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  min-width: 0;
}
.platform-logo {
  width: 20px;
  height: 20px;
  object-fit: contain;
  filter: grayscale(1);
  flex-shrink: 0;
}
.distro {
  font-size: var(--fs-heading);
  font-weight: 400;
  color: var(--text-primary);
  line-height: 1.2;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  min-width: 0;
}
.metric-label {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.18em;
  color: var(--text-muted);
  margin-top: 6px;
}
.row-label {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  letter-spacing: 0.12em;
}

.metric-rows {
  border-top: 1px solid var(--border-subtle);
  padding-top: 0.55rem;
  margin-top: 0.55rem;
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}
.metric-row {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  font-size: var(--fs-caption);
  gap: 0.5rem;
}
.row-label { color: var(--text-muted); flex-shrink: 0; }
.row-value {
  color: var(--text-secondary);
  font-weight: 600;
  text-align: right;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  min-width: 0;
}
.row-value.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
}

body[data-theme="dark"] .distro       { color: var(--text-primary); }
body[data-theme="dark"] .metric-label { color: var(--text-muted); }
body[data-theme="dark"] .metric-rows  { border-top-color: var(--border-subtle); }
body[data-theme="dark"] .row-label    { color: var(--text-muted); }
body[data-theme="dark"] .row-value    { color: var(--text-secondary); }
</style>
