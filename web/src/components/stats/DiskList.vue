<script setup lang="ts">
import { computed } from "vue";
import { usageBand, type TempThresholds, type UsageThresholds } from "@/utilities/usage";
import type { DiskUsageInformation } from "@/interfaces/SystemInformation";
import { formatSize } from "@/utilities/format-size";
import { mapDriveTemperatureColor } from "@/utilities/color-map";

const props = defineProps<{
  disks: DiskUsageInformation[];
  thresholds?: UsageThresholds;
  tempThresholds?: TempThresholds;
}>();

const rows = computed(() =>
  props.disks.map((disk) => {
    const busy = disk.io?.busy_percent;
    const hasBusy = typeof busy === "number" && Number.isFinite(busy) && busy >= 1;
    const awaitMs = disk.io?.avg_await_ms;
    const hasAwait = typeof awaitMs === "number" && Number.isFinite(awaitMs) && awaitMs > 0;
    const ioBadge = hasBusy
      ? hasAwait
        ? `${Math.round(busy)}% busy · ${awaitMs.toFixed(1)} ms`
        : `${Math.round(busy)}% busy`
      : null;
    const ioBand = hasBusy ? (busy >= 90 ? "critical" : busy >= 75 ? "warning" : "normal") : "normal";
    return {
      disk,
      band: usageBand(disk.percent, "disk", props.thresholds),
      ioBadge,
      ioBand,
    };
  }),
);

const size = (gib: number) => formatSize(gib, "GiB", 1);
</script>

<template>
  <div class="disk-list">
    <div v-for="{ disk, band, ioBadge, ioBand } in rows" :key="disk.mountpoint" class="disk-row" :class="`usage-${band}`">
      <div class="disk-head">
        <div class="disk-meta">
          <span class="disk-mount">{{ disk.mountpoint }}</span>
          <span class="disk-sub">
            <span class="disk-device">{{ disk.device }}</span>
            <span class="disk-fs">{{ disk.fstype }}</span>
            <span
              v-if="typeof disk.temp === 'number' && Number.isFinite(disk.temp) && disk.temp > 0"
              class="disk-temp"
              :style="{ color: mapDriveTemperatureColor(disk.temp, tempThresholds) }"
              title="Drive temperature"
            >{{ disk.temp.toFixed(0) }} °C</span>
            <span
              v-if="ioBadge"
              class="disk-io-badge"
              :class="`io-${ioBand}`"
              :title="disk.io?.queue_depth != null ? `Queue depth: ${disk.io.queue_depth}` : 'Drive I/O saturation'"
            >{{ ioBadge }}</span>
          </span>
        </div>
        <div class="disk-usage">
          <span class="used">{{ size(disk.used).value }}<span
            v-if="size(disk.used).unit !== size(disk.total).unit"
            class="unit"
          > {{ size(disk.used).unit }}</span></span>
          <span class="separator"> / </span>
          <span class="total">{{ size(disk.total).value }}<span class="unit"> {{ size(disk.total).unit }}</span></span>
          <span
            class="percent"
            :title="`Utilisation: ${band}`"
          >{{ disk.percent.toFixed(1) }}%</span>
        </div>
      </div>
      <div class="disk-bar">
        <div
          class="disk-bar-fill"
          :style="{ width: Math.min(100, Math.max(2, disk.percent)) + '%' }"
        ></div>
      </div>
    </div>
    <div v-if="!disks.length" class="disk-empty">
      No partitions reported.
    </div>
  </div>
</template>

<style scoped>
.disk-list {
  display: flex;
  flex-direction: column;
  gap: 1.1rem;
}

.disk-row {
  display: flex;
  flex-direction: column;
  gap: 0.45rem;
}

.disk-head {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  gap: 1rem;
  flex-wrap: wrap;
}

.disk-meta {
  display: flex;
  flex-direction: column;
  gap: 0.15rem;
  min-width: 0;
}

.disk-mount {
  font-family: "Lato", system-ui, sans-serif;
  font-size: var(--fs-body);
  font-weight: 600;
  color: var(--text-primary);
  letter-spacing: 0.01em;
  word-break: break-all;
}

.disk-sub {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  color: var(--text-muted);
  letter-spacing: 0.04em;
}

.disk-device { word-break: break-all; }

.disk-fs {
  display: inline-block;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--bg-elevated);
  color: var(--text-secondary);
  font-size: 10px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.08em;
}
.disk-temp {
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.disk-io-badge {
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  color: var(--text-muted);
}
.disk-io-badge.io-warning { color: var(--status-warn); }
.disk-io-badge.io-critical { color: var(--status-crit); }

.disk-usage {
  display: inline-flex;
  align-items: baseline;
  gap: 0.4rem;
  font-feature-settings: "tnum";
  font-variant-numeric: tabular-nums;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-caption);
  color: var(--text-secondary);
}
.disk-usage .used { font-weight: 600; }
.disk-usage .separator { color: var(--text-dim); }
.disk-usage .total { color: var(--text-secondary); }
.disk-usage .unit { color: var(--text-dim); font-size: var(--fs-micro); margin-left: 2px; }

.disk-usage .percent {
  margin-left: 0.55rem;
  padding: 1px 8px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--usage-tone) 11%, var(--bg-surface));
  color: var(--usage-tone);
  font-size: var(--fs-micro);
  font-weight: 700;
  font-family: "Lato", system-ui, sans-serif;
}
.disk-bar {
  height: 6px;
  background: var(--bg-elevated);
  border-radius: 999px;
  overflow: hidden;
  position: relative;
}
.disk-bar-fill {
  height: 100%;
  background: var(--usage-tone);
  border-radius: 999px;
  transition: width 0.3s ease;
}

.disk-empty {
  font-family: "Lato", system-ui, sans-serif;
  font-size: var(--fs-caption);
  color: var(--text-muted);
  text-align: center;
  padding: 1rem 0;
}

body[data-theme="dark"] .disk-mount { color: var(--text-primary); }
body[data-theme="dark"] .disk-sub   { color: var(--text-muted); }
body[data-theme="dark"] .disk-fs    {
  background: var(--border-default);
  color: var(--text-secondary);
}
body[data-theme="dark"] .disk-usage          { color: var(--text-secondary); }
body[data-theme="dark"] .disk-usage .total   { color: var(--text-muted); }
body[data-theme="dark"] .disk-usage .unit    { color: var(--text-dim); }
body[data-theme="dark"] .disk-usage .separator { color: var(--text-dim); }
body[data-theme="dark"] .disk-bar    { background: var(--border-default); }
body[data-theme="dark"] .disk-empty  { color: var(--text-muted); }
</style>
