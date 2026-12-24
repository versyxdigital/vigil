<script setup lang="ts">
import { computed, ref } from "vue";
import { usageBand, type TempThresholds, type UsageBand, type UsageThresholds } from "@/utilities/usage";
import type { CpuInformation } from "@/interfaces/SystemInformation";
import { mapTemperatureColor } from "@/utilities/color-map";

const props = defineProps<{
  detail: CpuInformation;
  band?: UsageBand;
  thresholds?: UsageThresholds;
  tempThresholds?: TempThresholds;
}>();

const showCores = ref(false);
const hasPerCore = computed(() => (props.detail.per_core?.length ?? 0) > 0);
const hasPhysicalSplit = computed(
  () =>
    typeof props.detail.physical_cores === "number" &&
    props.detail.physical_cores > 0 &&
    props.detail.physical_cores < props.detail.cores,
);
const coresTitle = computed(() => {
  const topology = hasPhysicalSplit.value
    ? `${props.detail.physical_cores} physical cores, ${props.detail.cores} logical threads`
    : undefined;
  if (!hasPerCore.value) return topology;
  const action = showCores.value ? "Hide per-core load" : "Show per-core load";
  return topology ? `${topology} — ${action}` : action;
});
const cores = computed(() => {
  // Skip per-core band allocations while collapsed so 1 s ticks stay free.
  if (!showCores.value || !props.detail.per_core?.length) return [];
  return props.detail.per_core.map((value, idx) => {
    const safe = Number.isFinite(value) ? Math.min(100, Math.max(0, value)) : 0;
    return {
      idx,
      value: safe,
      band: usageBand(safe, "cpu", props.thresholds),
    };
  });
});
</script>

<template>
  <div class="metric-block">
    <div class="metric-primary metric-num" :class="band && `usage-${band}`" :title="band ? `Utilisation: ${band}` : undefined">
      <span class="metric-value">{{ detail.usage }}</span>
      <span class="metric-unit">%</span>
    </div>
    <div class="metric-label">CPU LOAD</div>
  </div>
  <div class="metric-rows">
    <div v-if="detail.name" class="metric-row">
      <span class="row-label">MODEL</span>
      <span class="row-value mono row-name" :title="detail.name">{{ detail.name }}</span>
    </div>
    <div class="metric-row">
      <span class="row-label">FREQ</span>
      <span class="row-value mono">{{ detail.freq }} <span class="row-unit">MHz</span></span>
    </div>
    <div class="metric-row">
      <span class="row-label">TEMP</span>
      <!-- 0 means the host has no readable sensor (see the collector's
           Platform notes for Windows). -->
      <span
        v-if="detail.temp > 0"
        class="row-value mono"
        :title="detail.temp_source ? `Source: ${detail.temp_source}` : undefined"
      >
        <span :style="{ color: mapTemperatureColor(detail.temp, 'cpu', tempThresholds) }">{{ detail.temp.toFixed(1) }}</span>
        <span class="row-unit">°C</span>
      </span>
      <span v-else class="row-value mono row-na" title="No temperature sensor available">n/a</span>
    </div>
    <div class="metric-row">
      <span class="row-label">CORES</span>
      <button
        v-if="hasPerCore"
        type="button"
        class="cores-toggle mono"
        :aria-expanded="showCores"
        :title="coresTitle"
        @click="showCores = !showCores"
      >
        <span v-if="hasPhysicalSplit">{{ detail.physical_cores }}C / {{ detail.cores }}T</span>
        <span v-else>{{ detail.cores }} <span class="row-unit">vCPU</span></span>
        <font-awesome-icon
          :icon="showCores ? 'fa-solid fa-chevron-up' : 'fa-solid fa-chevron-down'"
          class="cores-chevron"
        />
      </button>
      <span v-else class="row-value mono" :title="coresTitle">
        <template v-if="hasPhysicalSplit">{{ detail.physical_cores }}C / {{ detail.cores }}T</template>
        <template v-else>{{ detail.cores }} <span class="row-unit">vCPU</span></template>
      </span>
    </div>
  </div>
  <div v-if="showCores && cores.length > 0" class="core-grid" role="list" aria-label="Per-core CPU load">
    <div
      v-for="core in cores"
      :key="core.idx"
      class="core-cell"
      :class="`usage-${core.band}`"
      role="listitem"
      :title="`Core ${core.idx}: ${core.value.toFixed(1)}%`"
    >
      <div class="core-head">
        <span class="core-id">C{{ core.idx }}</span>
        <span class="core-val">{{ core.value.toFixed(0) }}%</span>
      </div>
      <div class="core-bar">
        <div class="core-bar-fill" :style="{ width: Math.max(3, core.value) + '%' }"></div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.metric-block { margin-bottom: 0.65rem; }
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

.cores-toggle {
  display: inline-flex;
  align-items: center;
  gap: 0.3rem;
  border: 0;
  padding: 0;
  background: none;
  color: var(--text-secondary);
  font-size: var(--fs-caption);
  font-weight: 600;
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
  cursor: pointer;
}
.cores-toggle:hover { color: var(--accent-ink); }
.cores-toggle:focus-visible {
  outline: 2px solid var(--accent-ink);
  outline-offset: 2px;
  border-radius: 3px;
}
.cores-chevron {
  font-size: 9px;
  color: var(--text-dim);
}

.core-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(46px, 1fr));
  gap: 0.3rem 0.45rem;
  margin-top: 0.5rem;
  padding-top: 0.5rem;
  border-top: 1px solid var(--border-subtle);
}
.core-cell {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.core-head {
  display: flex;
  justify-content: space-between;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  line-height: 1.1;
  font-variant-numeric: tabular-nums;
}
.core-id { color: var(--text-dim); }
.core-val { color: var(--text-secondary); font-weight: 600; }
.core-bar {
  height: 3px;
  background: var(--bg-elevated);
  border-radius: 999px;
  overflow: hidden;
}
.core-bar-fill {
  height: 100%;
  background: var(--usage-tone);
  border-radius: 999px;
  transition: width 0.25s ease;
}

body[data-theme="dark"] .core-bar { background: var(--border-default); }
body[data-theme="dark"] .metric-value { color: var(--text-primary); }
body[data-theme="dark"] .metric-unit  { color: var(--text-muted); }
body[data-theme="dark"] .metric-label { color: var(--text-muted); }
body[data-theme="dark"] .metric-rows  { border-top-color: var(--border-subtle); }
body[data-theme="dark"] .row-label    { color: var(--text-muted); }
body[data-theme="dark"] .row-value    { color: var(--text-secondary); }
body[data-theme="dark"] .row-unit     { color: var(--text-dim); }
</style>
