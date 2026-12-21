<script setup lang="ts">
import { computed } from "vue";
import type { UsageBand } from "@/utilities/usage";
import type { MemoryInformation } from "@/interfaces/SystemInformation";
import { formatSize } from "@/utilities/format-size";

const props = defineProps<{
  detail: MemoryInformation;
  band?: UsageBand;
  /** What is fitted, where that is known: "DDR4 · Corsair" for memory. */
  hardware?: string;
}>();

const hardwareTitle = computed(() => {
  if (!props.hardware) return undefined;
  const used = props.detail.slots_used;
  const total = props.detail.slots_total;
  if (typeof used === "number" && typeof total === "number" && total > 0) {
    return `${props.hardware} (${used} / ${total} DIMM slots)`;
  }
  return props.hardware;
});

const swap = computed(() => {
  const totalGib = props.detail.swap_total;
  if (typeof totalGib !== "number" || !Number.isFinite(totalGib) || totalGib <= 0) return null;
  const total = formatSize(totalGib, "GiB", 1);
  const scale = { MiB: 1 / 1024, GiB: 1, TiB: 1024 }[total.unit];
  const usedGib = props.detail.swap_used;
  const used = typeof usedGib === "number" && Number.isFinite(usedGib) ? (usedGib / scale).toFixed(1) : "0.0";
  const pct = typeof props.detail.swap_percent === "number" && Number.isFinite(props.detail.swap_percent)
    ? `${props.detail.swap_percent.toFixed(1)}%`
    : undefined;
  return { used, total: total.value, unit: total.unit, pct };
});
</script>

<template>
  <div class="metric-block">
    <div class="metric-primary metric-num" :class="band && `usage-${band}`" :title="band ? `Utilisation: ${band}` : undefined">
      <span class="metric-value">{{ detail.percent }}</span>
      <span class="metric-unit">%</span>
    </div>
    <div class="metric-label">UTILISATION</div>
    <div class="usage-bar">
      <div
        class="usage-bar-fill"
        :class="`usage-${band ?? 'normal'}`"
        :style="{ width: Math.min(100, Math.max(2, detail.percent)) + '%' }"
      ></div>
    </div>
  </div>
  <div class="metric-rows">
    <div v-if="hardware" class="metric-row">
      <span class="row-label">TYPE</span>
      <span class="row-value mono row-name" :title="hardwareTitle">{{ hardware }}</span>
    </div>
    <div class="metric-row">
      <span class="row-label">FREE</span>
      <span class="row-value mono">{{ formatSize(detail.free).value }} <span class="row-unit">{{ formatSize(detail.free).unit }}</span></span>
    </div>
    <div class="metric-row">
      <span class="row-label">TOTAL</span>
      <span class="row-value mono">{{ formatSize(detail.total).value }} <span class="row-unit">{{ formatSize(detail.total).unit }}</span></span>
    </div>
    <div v-if="swap" class="metric-row" :title="swap.pct ? `Swap utilisation: ${swap.pct}` : undefined">
      <span class="row-label">SWAP</span>
      <span class="row-value mono">{{ swap.used }} / {{ swap.total }} <span class="row-unit">{{ swap.unit }}</span></span>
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
  margin-bottom: 0.5rem;
}
.row-label {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  letter-spacing: 0.12em;
}
.row-value.mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
}

.usage-bar {
  height: 4px;
  background: var(--bg-elevated);
  border-radius: 999px;
  overflow: hidden;
}
.usage-bar-fill {
  height: 100%;
  background: var(--usage-tone);
  border-radius: 999px;
  transition: width 0.5s ease, background 0.3s ease;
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
.row-unit { color: var(--text-dim); font-weight: 500; font-size: var(--fs-micro); margin-left: 3px; }

body[data-theme="dark"] .metric-value { color: var(--text-primary); }
body[data-theme="dark"] .metric-unit  { color: var(--text-muted); }
body[data-theme="dark"] .metric-label { color: var(--text-muted); }
body[data-theme="dark"] .usage-bar    { background: var(--border-default); }
body[data-theme="dark"] .metric-rows  { border-top-color: var(--border-subtle); }
body[data-theme="dark"] .row-label    { color: var(--text-muted); }
body[data-theme="dark"] .row-value    { color: var(--text-secondary); }
body[data-theme="dark"] .row-unit     { color: var(--text-dim); }
</style>
