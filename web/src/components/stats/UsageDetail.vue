<script setup lang="ts">
import type { UsageBand } from "@/utilities/usage";
import type { UsageInformation } from "@/interfaces/SystemInformation";
import { formatSize } from "@/utilities/format-size";

defineProps<{
  detail: UsageInformation;
  band?: UsageBand;
  /** What is fitted, where that is known: "DDR4 · Corsair" for memory. */
  hardware?: string;
}>();
</script>

<template>
  <div class="metric-block">
    <div class="metric-primary metric-num" :class="band && `usage-${band}`" :title="band ? `Utilisation: ${band}` : undefined">
      <span class="metric-value">{{ detail.percent }}</span>
      <span class="metric-unit">%</span>
    </div>
    <div class="metric-label">UTILIZATION</div>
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
      <span class="row-value mono row-name" :title="hardware">{{ hardware }}</span>
    </div>
    <div class="metric-row">
      <span class="row-label">FREE</span>
      <span class="row-value mono">{{ formatSize(detail.free).value }} <span class="row-unit">{{ formatSize(detail.free).unit }}</span></span>
    </div>
    <div class="metric-row">
      <span class="row-label">TOTAL</span>
      <span class="row-value mono">{{ formatSize(detail.total).value }} <span class="row-unit">{{ formatSize(detail.total).unit }}</span></span>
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
