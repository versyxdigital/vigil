<script setup lang="ts">
/**
 * The dashboard as the full dashboard's window shows it when made narrow:
 * one tight column made to be read at a glance and to fit without
 * scrolling. See useCompactLayout for when it is shown.
 */
import { computed, ref } from "vue";
import { useSystemStore } from "@/stores/system";
import { useTempUnitStore } from "@/stores/tempUnit";
import { formatSize } from "@/utilities/format-size";
import { formatRate } from "@/utilities/format-rate";
import { usageBand, type UsageBand, type UsageMetric } from "@/utilities/usage";
import { mapDriveTemperatureColor, mapTemperatureColor } from "@/utilities/color-map";
import { formatTemp } from "@/utilities/temperature";
import {
  diskName,
  diskThroughput,
  formatLinkSpeed,
  formatMinutes,
  formatNetIssue,
  gpuModel,
  memoryName,
  shownDisks,
} from "@/utilities/hardware";
import CompactCard from "./CompactCard.vue";
import CompactProcesses from "./CompactProcesses.vue";
import CompactServices from "./CompactServices.vue";
import SparkLine from "./SparkLine.vue";

const system = useSystemStore();
const tempUnit = useTempUnitStore();

const now = computed(() => (system.live ? system.realtime : system.data));
const platform = computed(() => system.data.platform);

const platformLogo = computed(() => {
  const file = /windows/i.test(platform.value?.distro ?? "") ? "windows.png" : "linux.png";
  return `${import.meta.env.BASE_URL}images/${file}`;
});

// "1 day, 6 hrs, 6 mins, 4 secs" as "1d 6h 6m 4s".
const uptime = computed(() => {
  const text = system.realtime.uptime ?? platform.value?.uptime ?? "";
  return text
    .replace(/\s*days?/g, "d")
    .replace(/\s*hrs?/g, "h")
    .replace(/\s*mins?/g, "m")
    .replace(/\s*secs?/g, "s")
    .replace(/,/g, "");
});

const percent = (value: number | undefined, decimals: number) =>
  typeof value === "number" && Number.isFinite(value) ? value.toFixed(decimals) : "–";

const frequency = computed(() => {
  const mhz = now.value.cpu?.freq ?? 0;
  if (mhz <= 0) return null;
  return mhz >= 1000 ? `${(mhz / 1000).toFixed(2)} GHz` : `${Math.round(mhz)} MHz`;
});
const cpuCoresLabel = computed(() => {
  const logical = now.value.cpu?.cores;
  const phys = now.value.cpu?.physical_cores;
  if (typeof logical !== "number") return "– cores";
  if (typeof phys === "number" && phys > 0 && phys < logical) {
    return `${phys}C/${logical}T`;
  }
  return `${logical} cores`;
});

// Used and total in one unit, the total's: "12.4 / 31.8 GiB".
function usage(detail: { used?: number; total?: number; free?: number } | undefined) {
  const total = formatSize(detail?.total, "GiB", 1);
  const scale = { MiB: 1 / 1024, GiB: 1, TiB: 1024 }[total.unit];
  const inTotalUnit = (gib: number | undefined) =>
    typeof gib === "number" && Number.isFinite(gib) ? (gib / scale).toFixed(1) : "–";
  return {
    used: inTotalUnit(detail?.used),
    total: total.value,
    unit: total.unit,
    free: inTotalUnit(detail?.free),
  };
}
const memory = computed(() => usage(now.value.mem));
const swapUsedLabel = computed(() => {
  const total = now.value.mem?.swap_total ?? 0;
  const used = now.value.mem?.swap_used ?? 0;
  if (!Number.isFinite(total) || total <= 0 || !Number.isFinite(used) || used < 0.05) return null;
  const s = formatSize(used, "GiB", 1);
  return `${s.value} ${s.unit}`;
});
// The graphics card, on a machine that has one the collector can read.
const gpu = computed(() => now.value.gpu ?? null);
const gpuMemory = computed(() => usage(gpu.value?.mem));

const battery = computed(() => {
  const b = now.value.battery;
  if (!b) return null;
  const pct = Math.min(100, Math.max(0, Number.isFinite(b.percent) ? b.percent : 0));
  const label =
    b.state === "charging"
      ? "Charging"
      : b.state === "discharging"
        ? "On battery"
        : b.state === "full"
          ? "Full · AC"
          : b.state === "plugged"
            ? "Plugged in"
            : b.ac_plugged
              ? "AC power"
              : "Battery";
  let detail = label;
  if (b.time_remaining_mins && b.time_remaining_mins > 0) {
    detail = `${label} · ${formatMinutes(b.time_remaining_mins)}`;
  }
  const band: UsageBand = !b.ac_plugged && pct <= 10
    ? "critical"
    : !b.ac_plugged && pct <= 20
      ? "warning"
      : "normal";
  return { pct, value: Math.round(pct).toString(), detail, band };
});

const rate = (bytes: number | undefined) => formatRate(bytes ?? 0);

// The Disk cards: one for each disk the collector lists, or one for the
// primary disk alone from a collector that lists none. Live readings
// carry the list only from newer collectors; until then it is as it was
// when the page loaded.
const disks = computed(() => {
  const live = system.live ? system.realtime.disks : undefined;
  const listed = shownDisks(live?.length ? live : system.data.disks);
  if (!listed.length) {
    const io = now.value.disk_io;
    return [
      {
        key: "",
        name: undefined,
        percent: now.value.disk?.percent,
        usage: usage(now.value.disk),
        io: rate((io?.read_bytes_per_sec ?? 0) + (io?.write_bytes_per_sec ?? 0)),
        busy:
          typeof io?.busy_percent === "number" && Number.isFinite(io.busy_percent) && io.busy_percent >= 5
            ? Math.round(io.busy_percent)
            : null,
        ioTitle: "Reads and writes, all disks",
        temp: null as number | null,
        history: system.history.diskIo,
      },
    ];
  }
  return listed.map((disk) => {
    // Nothing to say or draw for a disk whose reads and writes aren't
    // known.
    const throughput = diskThroughput(disk, listed, now.value.disk_io);
    const busyRaw = disk.io?.busy_percent ?? (listed.length === 1 ? now.value.disk_io?.busy_percent : undefined);
    const busy =
      typeof busyRaw === "number" && Number.isFinite(busyRaw) && busyRaw >= 5
        ? Math.round(busyRaw)
        : null;
    const temp = typeof disk.temp === "number" && Number.isFinite(disk.temp) && disk.temp > 0
      ? disk.temp
      : null;
    return {
      key: disk.mountpoint,
      name: diskName(disk),
      percent: disk.percent,
      usage: usage(disk),
      io: throughput === null ? null : rate(throughput),
      busy,
      ioTitle: "Reads and writes",
      temp,
      history: throughput === null ? null : (system.history.disks[disk.mountpoint] ?? []),
    };
  });
});
const rx = computed(() => rate(now.value.network?.rx_bytes_per_sec));
const tx = computed(() => rate(now.value.network?.tx_bytes_per_sec));

const CPU_CORES_KEY = "vigil:compact-cpu-cores-open";
const NET_IFACES_KEY = "vigil:compact-net-interfaces-open";

function readFlag(key: string): boolean {
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function writeFlag(key: string, value: boolean) {
  try {
    window.localStorage.setItem(key, value ? "1" : "0");
  } catch {
    // Storage disabled or unavailable.
  }
}

const cpuCoresOpen = ref(readFlag(CPU_CORES_KEY));
const netInterfacesOpen = ref(readFlag(NET_IFACES_KEY));

function toggleCpuCores() {
  cpuCoresOpen.value = !cpuCoresOpen.value;
  writeFlag(CPU_CORES_KEY, cpuCoresOpen.value);
}

function toggleNetInterfaces() {
  netInterfacesOpen.value = !netInterfacesOpen.value;
  writeFlag(NET_IFACES_KEY, netInterfacesOpen.value);
}

const hasPerCore = computed(() => (now.value.cpu?.per_core?.length ?? 0) > 0);
const cpuCores = computed(() => {
  // Skip per-core allocations while collapsed so 1 s ticks stay free.
  const list = now.value.cpu?.per_core;
  if (!cpuCoresOpen.value || !list?.length) return [];
  return list.map((raw, idx) => {
    const safe = Number.isFinite(raw) ? Math.min(100, Math.max(0, raw)) : 0;
    return {
      idx,
      label: `C${idx}`,
      value: safe,
      text: `${safe.toFixed(0)}%`,
      band: usageBand(safe, "cpu", system.usageThresholds),
    };
  });
});

const netInterfaces = computed(() => now.value.network_interfaces ?? []);
const netAdapterLabel = computed(() => {
  const n = netInterfaces.value.length;
  if (n === 1) return "1 adapter";
  if (n > 1) return `${n} adapters`;
  return undefined;
});
const netInterfaceRows = computed(() => {
  // Skip per-interface formatting while collapsed so 1 s ticks stay free.
  if (!netInterfacesOpen.value || !netInterfaces.value.length) return [];
  return netInterfaces.value.map((iface) => {
    const down = rate(iface.rx_bytes_per_sec);
    const up = rate(iface.tx_bytes_per_sec);
    return {
      name: iface.name,
      speed: formatLinkSpeed(iface.speed_mbps),
      down: `↓ ${down.value} ${down.unit}`,
      up: `↑ ${up.value} ${up.unit}`,
      issue: formatNetIssue(iface.dropin + iface.dropout, iface.error_in + iface.error_out),
    };
  });
});

const band = (metric: UsageMetric, value?: number) =>
  usageBand(value, metric, system.usageThresholds);
const PRIMARY = "var(--accent-ink)";
const COMPARE = "var(--accent-compare)";
</script>

<template>
  <div class="compact-root">
    <CompactCard :title="platform?.distro || 'Platform'">
      <template #icon><img :src="platformLogo" alt="" /></template>
      <template #sub>
        <span class="k">Kernel</span> {{ platform?.kernel || "–" }}
      </template>
      <template #aside>
        <div class="aside-label">Uptime</div>
        <div class="aside-value">{{ uptime || "–" }}</div>
      </template>
    </CompactCard>

    <CompactCard
      title="CPU"
      :name="now.cpu?.name || undefined"
      icon="fa-solid fa-microchip"
      :band="band('cpu', now.cpu?.usage)"
      :value="percent(now.cpu?.usage, 1)"
      unit="%"
      :expandable="hasPerCore"
      :expanded="cpuCoresOpen"
      :expand-label="cpuCoresOpen ? 'Hide per-core CPU usage' : 'Show per-core CPU usage'"
      @toggle="toggleCpuCores"
    >
      <template #sub>
        <template v-if="frequency">{{ frequency }} · </template>{{ cpuCoresLabel }}<template
          v-if="(now.cpu?.temp ?? 0) > 0"
        >
          ·
          <span
            :style="{ color: mapTemperatureColor(now.cpu.temp, 'cpu', system.tempThresholds) }"
            :title="now.cpu?.temp_source ? `Source: ${now.cpu.temp_source}` : undefined"
          >{{ formatTemp(now.cpu.temp, tempUnit.unit, 0) }}</span>
        </template>
      </template>
      <template #spark>
        <SparkLine
          :series="[{ values: system.history.cpu, color: PRIMARY }]"
          :floor="25"
          label="CPU use over the last minute"
        />
      </template>
      <template v-if="cpuCoresOpen && cpuCores.length > 0" #drawer>
        <div class="core-grid" role="list" aria-label="Per-core CPU usage">
          <div
            v-for="core in cpuCores"
            :key="core.idx"
            class="core-cell"
            :class="`usage-${core.band}`"
            role="listitem"
            :title="`Core ${core.idx}: ${core.value.toFixed(1)}%`"
          >
            <div class="core-head">
              <span class="core-id">{{ core.label }}</span>
              <span class="core-val">{{ core.text }}</span>
            </div>
            <div class="core-bar">
              <div class="core-bar-fill" :style="{ width: Math.max(3, core.value) + '%' }"></div>
            </div>
          </div>
        </div>
      </template>
    </CompactCard>

    <CompactCard
      v-if="gpu"
      title="GPU"
      :name="gpuModel(gpu.name) || undefined"
      icon="fa-solid fa-gpu-card"
      :band="band('gpu', gpu.usage)"
      :value="percent(gpu.usage, 1)"
      unit="%"
    >
      <template #sub>
        {{ gpuMemory.used }} / {{ gpuMemory.total }} {{ gpuMemory.unit }}<template
          v-if="typeof gpu.power_watts === 'number' && gpu.power_watts > 0"
        >
          · {{ Math.round(gpu.power_watts) }} W
        </template><template
          v-else-if="typeof gpu.fan_rpm === 'number' && gpu.fan_rpm > 0"
        >
          · {{ Math.round(gpu.fan_rpm) }} RPM
        </template><template v-if="gpu.temp > 0">
          ·
          <span :style="{ color: mapTemperatureColor(gpu.temp, 'gpu', system.tempThresholds) }">{{
            formatTemp(gpu.temp, tempUnit.unit, 0)
          }}</span>
        </template>
      </template>
      <template #spark>
        <SparkLine
          :series="[{ values: system.history.gpu, color: PRIMARY }]"
          :floor="25"
          label="GPU use over the last minute"
        />
      </template>
    </CompactCard>

    <CompactCard
      title="Memory"
      :name="memoryName(now.mem) || undefined"
      icon="fa-solid fa-memory"
      :band="band('memory', now.mem?.percent)"
      :value="percent(now.mem?.percent, 1)"
      unit="%"
      :bar="now.mem?.percent ?? 0"
    >
      <template #sub>
        <template v-if="swapUsedLabel">
          {{ memory.used }} / {{ memory.total }} {{ memory.unit }} · swap {{ swapUsedLabel }}
        </template>
        <template v-else>
          {{ memory.used }} / {{ memory.total }} {{ memory.unit }} · {{ memory.free }} free
        </template>
      </template>
      <template #spark>
        <SparkLine
          :series="[{ values: system.history.mem, color: PRIMARY }]"
          :max="100"
          label="Memory use over the last minute"
        />
      </template>
    </CompactCard>

    <CompactCard
      v-for="disk in disks"
      :key="disk.key"
      title="Disk"
      :name="disk.name"
      :tag="disk.temp !== null ? formatTemp(disk.temp, tempUnit.unit, 0) : undefined"
      :tag-color="disk.temp !== null ? mapDriveTemperatureColor(disk.temp, system.tempThresholds) : undefined"
      icon="fa-solid fa-hard-drive"
      :band="band('disk', disk.percent)"
      :value="percent(disk.percent, 1)"
      unit="%"
      :bar="disk.percent ?? 0"
    >
      <template #sub>
        {{ disk.usage.used }} / {{ disk.usage.total }} {{ disk.usage.unit }}<template v-if="disk.io">
          ·
          <span :title="disk.ioTitle">{{ disk.io.value }} {{ disk.io.unit }}</span>
        </template><template v-if="disk.busy !== null">
          · {{ disk.busy }}% busy
        </template>
      </template>
      <template v-if="disk.history" #spark>
        <SparkLine
          :series="[{ values: disk.history, color: PRIMARY }]"
          :floor="1024 * 1024"
          :label="`Reads and writes${disk.name ? ` of ${disk.name}` : ''} over the last minute`"
        />
      </template>
    </CompactCard>

    <CompactCard
      title="Network"
      :name="netAdapterLabel"
      icon="fa-solid fa-tower-broadcast"
      :expandable="netInterfaces.length > 0"
      :expanded="netInterfacesOpen"
      :expand-label="netInterfacesOpen ? 'Hide network interfaces' : 'Show network interfaces'"
      @toggle="toggleNetInterfaces"
    >
      <template #sub>
        <span :style="{ color: PRIMARY }">↓ {{ rx.value }} {{ rx.unit }}</span>
        ·
        <span :style="{ color: COMPARE }">↑ {{ tx.value }} {{ tx.unit }}</span>
      </template>
      <template #spark>
        <SparkLine
          :series="[
            { values: system.history.tx, color: COMPARE, dashed: true },
            { values: system.history.rx, color: PRIMARY },
          ]"
          :floor="64 * 1024"
          label="Network traffic in and out over the last minute"
        />
      </template>
      <template v-if="netInterfacesOpen && netInterfaceRows.length > 0" #drawer>
        <ul class="iface-list" aria-label="Network interfaces">
          <li v-for="iface in netInterfaceRows" :key="iface.name" class="iface-row">
            <span class="iface-name" :title="iface.name">{{ iface.name }}</span>
            <span v-if="iface.speed" class="iface-badge">{{ iface.speed }}</span>
            <span v-if="iface.issue" class="iface-badge iface-issue">{{ iface.issue }}</span>
            <span class="iface-rate" :style="{ color: PRIMARY }">{{ iface.down }}</span>
            <span class="iface-rate" :style="{ color: COMPARE }">{{ iface.up }}</span>
          </li>
        </ul>
      </template>
    </CompactCard>

    <CompactCard
      v-if="battery"
      title="Battery"
      icon="fa-solid fa-battery-three-quarters"
      :band="battery.band"
      :value="battery.value"
      unit="%"
      :value-title="`Battery charge: ${battery.value}% (${battery.detail})`"
      :bar="battery.pct"
      bar-label="Battery charge"
    >
      <template #sub>{{ battery.detail }}</template>
    </CompactCard>

    <CompactServices />
    <CompactProcesses />
  </div>
</template>

<style scoped>
.compact-root {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 8px;
  min-width: 0;
}
.k {
  color: var(--c-dim);
}
.aside-label {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  font-weight: 600;
  letter-spacing: 0.12em;
  text-transform: uppercase;
  color: var(--c-dim);
  line-height: 1.15;
}
.aside-value {
  margin-top: 2px;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 11px;
  color: var(--c-text);
  font-variant-numeric: tabular-nums;
  line-height: 1.15;
}

.core-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 6px 10px;
  padding: 8px 10px 9px;
}
@media (min-width: 540px) {
  .core-grid { grid-template-columns: repeat(6, minmax(0, 1fr)); }
}
@media (min-width: 700px) {
  .core-grid { grid-template-columns: repeat(8, minmax(0, 1fr)); }
}
.core-cell {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
}
.core-head {
  display: flex;
  justify-content: space-between;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  line-height: 1.1;
  font-variant-numeric: tabular-nums;
}
.core-id { color: var(--c-dim); }
.core-val { color: var(--c-text); font-weight: 600; }
.core-cell.usage-warning .core-val,
.core-cell.usage-critical .core-val { color: var(--usage-tone); }
.core-bar {
  height: 3px;
  border-radius: 999px;
  background: var(--c-track);
  overflow: hidden;
}
.core-bar-fill {
  height: 100%;
  border-radius: inherit;
  background: var(--usage-tone, var(--accent-ink));
}

.iface-list {
  list-style: none;
  margin: 0;
  padding: 0 0 2px;
}
.iface-row {
  display: flex;
  align-items: center;
  gap: 6px;
  min-height: 24px;
  padding: 0 10px;
  min-width: 0;
}
.iface-row + .iface-row {
  border-top: 1px solid var(--c-hair);
}
.iface-name {
  flex: 1 1 auto;
  min-width: 0;
  font-size: 10.5px;
  font-weight: 600;
  color: var(--c-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.iface-badge {
  flex: 0 0 auto;
  padding: 1px 5px;
  border-radius: 4px;
  background: var(--c-track);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9px;
  line-height: 1.3;
  color: var(--c-muted);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.iface-issue {
  background: color-mix(in srgb, var(--c-warn) 14%, transparent);
  color: var(--c-warn);
}
.iface-rate {
  flex: 0 0 auto;
  min-width: 74px;
  text-align: right;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10px;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
</style>

<!-- Shared by the cards and panels under this root, which are separate
     components. -->
<style>
.compact-root {
  --c-surface: var(--bg-surface);
  --c-border: var(--border-default);
  --c-hair: var(--border-subtle);
  --c-track: var(--bg-elevated);
  --c-text: var(--text-primary);
  --c-muted: var(--text-secondary);
  --c-dim: var(--text-dim);
  --c-accent: var(--accent-ink);
  --c-ok: var(--status-ok);
  --c-warn: var(--status-warn);
  --c-crit: var(--status-crit);
}

.compact-root .compact-panel {
  border-radius: 9px;
  background: var(--c-surface);
  border: 1px solid var(--c-border);
  overflow: hidden;
  min-width: 0;
}
.compact-root .panel-head {
  display: flex;
  align-items: center;
  gap: 9px;
  height: 32px;
  padding: 0 10px;
  color: var(--c-text);
}
.compact-root .panel-icon {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border-radius: 6px;
  font-size: 10px;
  color: var(--text-secondary);
  background: var(--bg-elevated);
}
.compact-root .panel-title {
  margin: 0;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.09em;
  line-height: 1;
  text-transform: uppercase;
  color: var(--c-text);
}
.compact-root .panel-link {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 0;
  border: 0;
  background: none;
  font-size: 10.5px;
  font-weight: 600;
  color: var(--c-accent);
  cursor: pointer;
}
.compact-root .panel-link:hover { text-decoration: underline; }
.compact-root .panel-link:focus-visible {
  outline: 2px solid var(--c-accent);
  outline-offset: 2px;
  border-radius: 3px;
}
.compact-root .panel-link svg { font-size: 9px; }
</style>
