<script setup lang="ts">
import type { TempThresholds, UsageBand } from "@/utilities/usage";
import { computed } from "vue";
import type { GpuInformation } from "@/interfaces/SystemInformation";
import { mapTemperatureColor } from "@/utilities/color-map";
import { formatSize } from "@/utilities/format-size";
import { gpuModel } from "@/utilities/hardware";

const props = defineProps<{
  detail: GpuInformation;
  band?: UsageBand;
  tempThresholds?: TempThresholds;
  /** All detected GPUs when the host has more than one. */
  gpus?: GpuInformation[];
  selectedIndex?: number;
}>();

const emit = defineEmits<{
  (e: "select", index: number): void;
}>();

// Used and total in one unit, the total's: "2.6 / 8.0 GiB".
const memory = computed(() => {
  const total = formatSize(props.detail.mem?.total, "GiB", 1);
  const scale = { MiB: 1 / 1024, GiB: 1, TiB: 1024 }[total.unit];
  const used = props.detail.mem?.used;
  return {
    used: typeof used === "number" && Number.isFinite(used) ? (used / scale).toFixed(1) : "–",
    total: total.value,
    unit: total.unit,
  };
});

const powerFan = computed(() => {
  const w =
    typeof props.detail.power_watts === "number" &&
    Number.isFinite(props.detail.power_watts) &&
    props.detail.power_watts > 0
      ? Math.round(props.detail.power_watts)
      : null;
  const rpm =
    typeof props.detail.fan_rpm === "number" &&
    Number.isFinite(props.detail.fan_rpm) &&
    props.detail.fan_rpm > 0
      ? Math.round(props.detail.fan_rpm)
      : null;
  if (w !== null && rpm !== null) {
    return { label: "POWER / FAN", text: `${w} W · ${rpm} RPM` };
  }
  if (w !== null) {
    return { label: "POWER", text: `${w} W` };
  }
  if (rpm !== null) {
    return { label: "FAN", text: `${rpm} RPM` };
  }
  return null;
});
</script>

<template>
  <div class="metric-block">
    <div class="gpu-top-row">
      <div class="metric-primary metric-num" :class="band && `usage-${band}`" :title="band ? `Utilisation: ${band}` : undefined">
        <span class="metric-value">{{ detail.usage }}</span>
        <span class="metric-unit">%</span>
      </div>
      <div
        v-if="gpus && gpus.length > 1"
        class="gpu-switcher"
        role="group"
        aria-label="Select GPU"
      >
        <button
          v-for="(item, idx) in gpus"
          :key="idx"
          type="button"
          class="gpu-pill"
          :class="{ active: (selectedIndex ?? 0) === idx }"
          :aria-pressed="(selectedIndex ?? 0) === idx"
          :aria-label="`GPU ${idx}: ${item.name}`"
          :title="item.name"
          @click="emit('select', idx)"
        >
          #{{ idx }}
        </button>
      </div>
    </div>
    <div class="metric-label">GPU LOAD</div>
  </div>
  <div class="metric-rows">
    <div class="metric-row">
      <span class="row-label">MODEL</span>
      <!-- Without its maker, which the full name in the tooltip has. -->
      <span class="row-value mono row-name" :title="detail.name">{{ gpuModel(detail.name) }}</span>
    </div>
    <div class="metric-row">
      <span class="row-label">VRAM</span>
      <span class="row-value mono">{{ memory.used }} / {{ memory.total }} <span class="row-unit">{{ memory.unit }}</span></span>
    </div>
    <div class="metric-row">
      <span class="row-label">TEMP</span>
      <!-- 0 means the card's driver doesn't report one. -->
      <span v-if="detail.temp > 0" class="row-value mono">
        <span :style="{ color: mapTemperatureColor(detail.temp, 'gpu', tempThresholds) }">{{ detail.temp.toFixed(1) }}</span>
        <span class="row-unit">°C</span>
      </span>
      <span v-else class="row-value mono row-na" title="No temperature sensor available">n/a</span>
    </div>
    <div v-if="powerFan" class="metric-row">
      <span class="row-label">{{ powerFan.label }}</span>
      <span class="row-value mono">{{ powerFan.text }}</span>
    </div>
  </div>
</template>

<style scoped>
.metric-block { margin-bottom: 0.65rem; }
.gpu-top-row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 0.4rem;
}
.gpu-switcher {
  display: inline-flex;
  gap: 3px;
  flex-shrink: 0;
}
.gpu-pill {
  border: 1px solid var(--border-default);
  background: var(--bg-elevated);
  color: var(--text-muted);
  border-radius: 5px;
  padding: 1px 5px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10px;
  font-weight: 600;
  line-height: 1.3;
  cursor: pointer;
}
.gpu-pill:hover { color: var(--text-primary); }
.gpu-pill.active {
  background: var(--accent-muted);
  color: var(--accent-ink);
  border-color: var(--border-accent);
}
.gpu-pill:focus-visible {
  outline: 2px solid var(--accent-ink);
  outline-offset: 2px;
}
.metric-primary {
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
  line-height: 1;
}
.metric-value {
  font-size: var(--fs-hero);
  font-weight: 400;
  color: var(--text-primary);
}
.metric-unit {
  font-size: var(--fs-body);
  color: var(--text-muted);
  font-weight: 500;
  margin-left: 4px;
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
.row-value.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
}
.row-label {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  letter-spacing: 0.12em;
}

.metric-rows {
  border-top: 1px solid var(--border-subtle);
  padding-top: 0.55rem;
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}
.metric-row {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  gap: 0.75rem;
  font-size: var(--fs-caption);
}
/* A part's name: cut short rather than wrapped where the card is narrow. */
.row-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.row-label { color: var(--text-muted); }
.row-value {
  color: var(--text-secondary);
  font-weight: 600;
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
}
.row-na { color: var(--text-dim); }
.row-unit { color: var(--text-dim); font-weight: 500; font-size: var(--fs-micro); margin-left: 3px; }

body[data-theme="dark"] .metric-value { color: var(--text-primary); }
body[data-theme="dark"] .metric-unit  { color: var(--text-muted); }
body[data-theme="dark"] .metric-label { color: var(--text-muted); }
body[data-theme="dark"] .metric-rows  { border-top-color: var(--border-subtle); }
body[data-theme="dark"] .row-label    { color: var(--text-muted); }
body[data-theme="dark"] .row-value    { color: var(--text-secondary); }
body[data-theme="dark"] .row-unit     { color: var(--text-dim); }
</style>
