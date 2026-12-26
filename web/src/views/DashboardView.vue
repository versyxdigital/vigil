<script setup lang="ts">
import { computed, onBeforeMount, onBeforeUnmount, onMounted, ref } from "vue";
import { config } from "@/config";
import { useLoadingStore } from "@/stores/loading";
import { useSystemStore } from "@/stores/system";
import { useAuthStore } from "@/stores/auth";
import { useThemeStore } from "@/stores/theme";
import { useTempUnitStore } from "@/stores/tempUnit";
import { useDocumentTitle } from "@/composables/useDocumentTitle";
import SectionHeader from "@/components/SectionHeader.vue";
import StatCard from "@/components/stats/StatCard.vue";
import PlatformDetail from "@/components/stats/PlatformDetail.vue";
import CpuDetail from "@/components/stats/CpuDetail.vue";
import GpuDetail from "@/components/stats/GpuDetail.vue";
import UsageDetail from "@/components/stats/UsageDetail.vue";
import GaugeChart from "@/components/charts/GaugeChart.vue";
import RealtimeLineChart from "@/components/charts/RealtimeLineChart.vue";
import NetworkTrafficChart from "@/components/charts/NetworkTrafficChart.vue";
import DiskIoChart from "@/components/charts/DiskIoChart.vue";
import BarChart from "@/components/charts/BarChart.vue";
import PieChart from "@/components/charts/PieChart.vue";
import ServiceStatus from "@/components/ServiceStatus.vue";
import IncidentTimeline from "@/components/IncidentTimeline.vue";
import DiskList from "@/components/stats/DiskList.vue";
import DataTable from "@/components/DataTable.vue";
import CompactDashboard from "@/components/compact/CompactDashboard.vue";
import { useCompactLayout } from "@/composables/useCompactLayout";
import { useWindowFrame } from "@/composables/useWindowFrame";
import { useEvents } from "@/composables/useEvents";
import { tempBand, usageBand } from "@/utilities/usage";
import { formatLinkSpeed as formatSpeed, memoryName } from "@/utilities/hardware";
import { zipNullableSeries, zipSeries } from "@/utilities/chart-window";
import { downloadHistoryCsv } from "@/utilities/csv-export";
import { rateText } from "@/utilities/format-rate";
import { convertTemp, tempChartRange, tempUnitSymbol } from "@/utilities/temperature";
import type { RealtimeDataPoint } from "@/interfaces/ChartRegistry";

useDocumentTitle("Host Overview");

const loader = useLoadingStore();
const system = useSystemStore();
const auth = useAuthStore();
const theme = useThemeStore();
const tempUnit = useTempUnitStore();
// The full dashboard's window made narrow gets a layout of its own.
const { compact } = useCompactLayout();
const { framed } = useWindowFrame();

// Every graphics card the collector can read (primary first), with an
// optional switcher when a machine has more than one (e.g. iGPU + dGPU).
const activeSource = computed(() => (system.live ? system.realtime : system.data));
const gpus = computed(() => {
  const list = activeSource.value.gpus;
  if (list && list.length > 0) return list;
  return activeSource.value.gpu ? [activeSource.value.gpu] : [];
});
const selectedGpuIdx = ref(0);
const activeGpuIdx = computed(() =>
  gpus.value.length > 0 ? Math.min(selectedGpuIdx.value, gpus.value.length - 1) : 0,
);
const gpu = computed(() => gpus.value[activeGpuIdx.value] ?? null);
const networkInterfaces = computed(() => activeSource.value.network_interfaces ?? []);
const showAdapters = ref(false);
const eventsEnabled = computed(() => !compact.value);
const {
  events,
  activeCount: activeAlerts,
  severity: alertSeverity,
  snoozedUntilMs: alertsSnoozedUntilMs,
  now: eventsNow,
} = useEvents(eventsEnabled);
const alertsSnoozed = computed(
  () => alertsSnoozedUntilMs.value !== null && alertsSnoozedUntilMs.value > eventsNow.value,
);
const showIncidents = ref(false);
const formatLinkSpeed = (mbps?: number) => formatSpeed(mbps) ?? "–";

const bands = computed(() => {
  const metrics = activeSource.value;
  const thresholds = system.usageThresholds;
  return {
    cpu: usageBand(metrics.cpu?.usage, "cpu", thresholds),
    gpu: usageBand(gpu.value?.usage, "gpu", thresholds),
    memory: usageBand(metrics.mem?.percent, "memory", thresholds),
    disk: usageBand(metrics.disk?.percent, "disk", thresholds),
  };
});
const statColumn = computed(() =>
  gpu.value ? "col-sm-12 col-md-6 col-lg" : "col-sm-12 col-md-6 col-lg-3",
);

const CHART_WINDOWS = [
  { label: "30s", ms: 30_000 },
  { label: "1m", ms: 60_000 },
  { label: "5m", ms: 300_000 },
  { label: "15m", ms: 900_000 },
] as const;
const chartWindowMs = ref<number>(30_000);
const chartsPaused = ref(false);
const chartMetricMode = ref<"load" | "temps">("load");
const hasTempSensors = computed(
  () =>
    (system.realtime.cpu?.temp ?? 0) > 0 ||
    (system.realtime.gpu?.temp ?? 0) > 0 ||
    system.longHistory.cpuTemp.some((v) => v !== null) ||
    system.longHistory.gpuTemp.some((v) => v !== null),
);
const activeChartMode = computed<"load" | "temps">(() =>
  chartMetricMode.value === "temps" && hasTempSensors.value ? "temps" : "load",
);
const chartColumn = computed(() =>
  gpu.value ? "col-sm-12 col-md-6 col-xl" : "col-sm-12 col-md-6 col-lg-3",
);
const chartWindowLabel = computed(
  () => CHART_WINDOWS.find((w) => w.ms === chartWindowMs.value)?.label ?? "30s",
);
const cpuTempBand = computed(() =>
  tempBand(system.realtime.cpu?.temp, "cpu", system.tempThresholds),
);
const gpuTempBand = computed(() =>
  tempBand(system.realtime.gpu?.temp, "gpu", system.tempThresholds),
);
const tempSymbol = computed(() => tempUnitSymbol(tempUnit.unit));
const tempRange = computed(() => tempChartRange(tempUnit.unit));
const cpuChartPoint = computed<number | null>(() => {
  if (activeChartMode.value !== "temps") return system.realtime.cpu.usage;
  const raw = system.realtime.cpu.temp ?? 0;
  return Number.isFinite(raw) && raw > 0 ? convertTemp(raw, tempUnit.unit) : null;
});
const gpuChartPoint = computed<number | null>(() => {
  if (activeChartMode.value !== "temps") return system.realtime.gpu?.usage ?? 0;
  const raw = system.realtime.gpu?.temp ?? 0;
  return Number.isFinite(raw) && raw > 0 ? convertTemp(raw, tempUnit.unit) : null;
});
const convertTempSeries = (points: RealtimeDataPoint[]) =>
  tempUnit.unit === "f"
    ? points.map((p) => ({ time: p.time, value: convertTemp(p.value, "f") }))
    : points;

// Lazy seed getters: read non-reactive ``longHistory`` only when a chart
// runs ``draw()`` (mount, resize, timeframe switch, unit switch, or history
// hydration) rather than allocating new point arrays on every live tick.
const getNetRxSeed = () => zipSeries(system.longHistory.tsMs, system.longHistory.rx);
const getNetTxSeed = () => zipSeries(system.longHistory.tsMs, system.longHistory.tx);
const getDiskReadSeed = () => zipSeries(system.longHistory.tsMs, system.longHistory.diskRead);
const getDiskWriteSeed = () => zipSeries(system.longHistory.tsMs, system.longHistory.diskWrite);
const getCpuSeed = () =>
  activeChartMode.value === "temps"
    ? convertTempSeries(zipNullableSeries(system.longHistory.tsMs, system.longHistory.cpuTemp))
    : zipSeries(system.longHistory.tsMs, system.longHistory.cpu);
const getGpuSeed = () =>
  activeChartMode.value === "temps"
    ? convertTempSeries(zipNullableSeries(system.longHistory.tsMs, system.longHistory.gpuTemp))
    : zipNullableSeries(system.longHistory.tsMs, system.longHistory.gpu);
const getMemSeed = () => zipSeries(system.longHistory.tsMs, system.longHistory.memUsed);

function exportCsv() {
  downloadHistoryCsv(system.longHistory);
}

type ProcessOrder = "mem" | "cpu" | "gpu";
const processesView = ref<"charts" | "table">("charts");
const selectedProcessMetric = ref<ProcessOrder>("mem");

// Select the active source first (matching CompactProcesses) so live mode
// never falls back to stale static lists when a list empties or disappears.
const processSource = computed(() => (system.live ? system.realtime : system.data));
const processesByMem = computed(() => processSource.value.processes ?? []);
const processesByCpu = computed(() => {
  const byCpu = processSource.value.processes_by_cpu;
  return byCpu && byCpu.length > 0 ? byCpu : processesByMem.value;
});
const processesByGpu = computed(() => processSource.value.processes_by_gpu ?? []);
const hasGpuProcesses = computed(() => processesByGpu.value.length > 0);
const processesMetric = computed<ProcessOrder>(() =>
  selectedProcessMetric.value === "gpu" && !hasGpuProcesses.value
    ? "mem"
    : selectedProcessMetric.value,
);

const processesData = computed(() => {
  if (processesMetric.value === "cpu") return processesByCpu.value;
  if (processesMetric.value === "gpu") return processesByGpu.value;
  return processesByMem.value;
});
const cpuCores = computed(() => {
  const cores = (system.live ? system.realtime.cpu?.cores : system.data.cpu?.cores) ?? 1;
  return cores > 0 ? cores : 1;
});
const processChartUnit = computed(() => (processesMetric.value === "mem" ? "MiB" : "%"));
const processChartDivisor = computed(() =>
  processesMetric.value === "cpu" ? cpuCores.value : 1,
);
const processesSubtitle = computed(() => {
  if (processesMetric.value === "cpu") return "Per-process CPU · top 10";
  if (processesMetric.value === "gpu") return "Per-process GPU · top 10";
  return "Per-process memory · top 10";
});

// Scale the memory chart to this host's RAM rather than a fixed 16 GiB.
const memAxisMax = computed(() =>
  Math.max(1, Math.ceil(system.realtime.mem.total || system.data.mem?.total || 16)),
);

// In the mode chosen last time, else the build's default. Coming back from
// Settings finds it already running and changes nothing. On remote browser
// loads, wait for the quick /auth/status check so token-protected servers show
// AuthGate cleanly without firing an initial 401 burst.
let active = true;
function onKeyDown(event: KeyboardEvent) {
  if (auth.locked || event.ctrlKey || event.metaKey || event.altKey) return;
  const target = event.target as HTMLElement | null;
  if (
    target &&
    (target.tagName === "INPUT" ||
      target.tagName === "TEXTAREA" ||
      target.tagName === "SELECT" ||
      target.isContentEditable)
  ) {
    return;
  }
  const key = event.key;
  if (key === "l" || key === "L") {
    system.toggle();
    return;
  }
  if (key === "t" || key === "T") {
    theme.toggle();
    return;
  }
  if (compact.value) return;
  if ((key === "i" || key === "I") && (events.value.length > 0 || alertsSnoozed.value)) {
    showIncidents.value = !showIncidents.value;
    return;
  }
  if (!system.live) return;
  if (key === " " && target?.tagName !== "BUTTON" && target?.tagName !== "A") {
    event.preventDefault();
    chartsPaused.value = !chartsPaused.value;
    return;
  }
  const idx = ["1", "2", "3", "4"].indexOf(key);
  if (idx !== -1) {
    chartWindowMs.value = CHART_WINDOWS[idx].ms;
  }
}
onMounted(() => {
  window.addEventListener("keydown", onKeyDown);
});
onBeforeUnmount(() => {
  active = false;
  window.removeEventListener("keydown", onKeyDown);
});
onBeforeMount(async () => {
  if (!framed.value && !auth.checked) {
    await auth.checkStatus();
    if (!active || auth.locked) return;
  }
  const connectionType = system.connectionType ?? config.api.connectionType;
  system.connect({ websocket: connectionType === "websocket" });
});
</script>

<template>
  <Transition name="fade">
    <CompactDashboard v-if="loader.loaded && !auth.locked && compact" />
    <div v-else-if="loader.loaded && !auth.locked" class="container-fluid py-0 py-md-2 dashboard-root">
      <!-- Top stat cards -->
      <section id="statistics" class="page-section mt-0">
        <div class="row g-2">
          <!-- Alone on its row at the width where the cards go two by
               two, when there are five of them. -->
          <div class="d-flex align-items-stretch" :class="[statColumn, { 'col-md-12': gpu }]">
            <StatCard title="Platform" icon="fa-solid fa-server">
              <template #detail>
                <PlatformDetail
                  :detail="system.data.platform"
                  :uptime="system.realtime.uptime"
                  :battery="activeSource.battery ?? null"
                  :pressure="activeSource.pressure ?? null"
                />
              </template>
            </StatCard>
          </div>
          <div class="d-flex align-items-stretch" :class="statColumn">
            <StatCard title="CPU" icon="fa-solid fa-microchip">
              <template #detail>
                <CpuDetail
                  :band="bands.cpu"
                  :detail="system.live ? system.realtime.cpu : system.data.cpu"
                  :thresholds="system.usageThresholds"
                  :temp-thresholds="system.tempThresholds"
                  :temp-unit="tempUnit.unit"
                />
              </template>
            </StatCard>
          </div>
          <div v-if="gpu" class="d-flex align-items-stretch" :class="statColumn">
            <StatCard title="GPU" icon="fa-solid fa-gpu-card">
              <template #detail>
                <GpuDetail
                  :detail="gpu"
                  :band="bands.gpu"
                  :temp-thresholds="system.tempThresholds"
                  :temp-unit="tempUnit.unit"
                  :gpus="gpus"
                  :selected-index="activeGpuIdx"
                  @select="selectedGpuIdx = $event"
                />
              </template>
            </StatCard>
          </div>
          <div class="d-flex align-items-stretch" :class="statColumn">
            <StatCard title="Memory" icon="fa-solid fa-memory">
              <template #detail>
                <UsageDetail
                  :band="bands.memory"
                  :detail="system.live ? system.realtime.mem : system.data.mem"
                  :hardware="memoryName(system.data.mem) || undefined"
                />
              </template>
            </StatCard>
          </div>
          <div class="d-flex align-items-stretch" :class="statColumn">
            <StatCard title="Disk" icon="fa-solid fa-hard-drive">
              <template #detail>
                <UsageDetail
                  :band="bands.disk"
                  :detail="system.live ? system.realtime.disk : system.data.disk"
                />
              </template>
            </StatCard>
          </div>
        </div>
      </section>

      <!-- Row 2: services / compact resource gauges -->
      <section id="status-row" class="page-section">
        <div class="row g-2">
          <div class="col-sm-12 col-lg-6 d-flex">
            <ServiceStatus class="flex-fill" />
          </div>
          <div class="col-sm-12 col-lg-6 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="System Resources"
                subtitle="Live utilisation"
                icon="fa-solid fa-gauge-high"
              >
                <template
                  v-if="
                    events.length > 0 ||
                    alertsSnoozed ||
                    (!system.live && networkInterfaces.length > 0)
                  "
                  #right
                >
                  <div class="header-actions">
                    <button
                      v-if="events.length > 0 || alertsSnoozed"
                      type="button"
                      class="adapters-toggle"
                      :class="{
                        active: showIncidents,
                        'alert-pill-warn':
                          (activeAlerts > 0 && alertSeverity === 'warning') ||
                          (activeAlerts === 0 && alertsSnoozed),
                        'alert-pill-crit': activeAlerts > 0 && alertSeverity === 'critical',
                      }"
                      :aria-expanded="showIncidents"
                      @click="showIncidents = !showIncidents"
                    >
                      <font-awesome-icon
                        v-if="alertsSnoozed"
                        icon="fa-solid fa-bell-slash"
                      />
                      <span v-else-if="activeAlerts > 0" class="alert-dot"></span>
                      <span>
                        {{
                          activeAlerts > 0
                            ? `${activeAlerts} ${activeAlerts === 1 ? "Alert" : "Alerts"}`
                            : alertsSnoozed && events.length === 0
                              ? "Alerts Muted"
                              : `Incidents (${events.length})`
                        }}
                      </span>
                      <font-awesome-icon
                        :icon="showIncidents ? 'fa-solid fa-chevron-up' : 'fa-solid fa-chevron-down'"
                        class="adapters-chevron"
                      />
                    </button>
                    <button
                      v-if="!system.live && networkInterfaces.length > 0"
                      type="button"
                      class="adapters-toggle"
                      :class="{ active: showAdapters }"
                      :aria-expanded="showAdapters"
                      @click="showAdapters = !showAdapters"
                    >
                      <span>Adapters ({{ networkInterfaces.length }})</span>
                      <font-awesome-icon
                        :icon="showAdapters ? 'fa-solid fa-chevron-up' : 'fa-solid fa-chevron-down'"
                        class="adapters-chevron"
                      />
                    </button>
                  </div>
                </template>
              </SectionHeader>
              <div class="panel-body resource-gauges-body">
                <div class="resource-gauge-cell">
                  <GaugeChart
                    title="CPU"
                    id="cpu"
                    :band="bands.cpu"
                    :metric="
                      system.live
                        ? system.realtime.cpu.usage
                        : system.data.cpu.usage
                    "
                    format="{y}%"
                  />
                </div>
                <div v-if="gpu" class="resource-gauge-cell">
                  <GaugeChart title="GPU" id="gpu" :band="bands.gpu" :metric="gpu.usage" format="{y}%" />
                </div>
                <div class="resource-gauge-cell">
                  <GaugeChart
                    title="Memory"
                    id="mem"
                    :band="bands.memory"
                    :metric="
                      system.live
                        ? system.realtime.mem.percent
                        : system.data.mem.percent
                    "
                    format="{y}%"
                  />
                </div>
                <div class="resource-gauge-cell">
                  <GaugeChart
                    title="Disk"
                    id="disk"
                    :band="bands.disk"
                    :metric="
                      system.live
                        ? system.realtime.disk.percent
                        : system.data.disk.percent
                    "
                    format="{y}%"
                  />
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Expandable incident timeline (shown on toggle when incidents or mute exist) -->
      <section
        v-if="showIncidents && (events.length > 0 || alertsSnoozed)"
        id="incidents"
        class="page-section"
      >
        <IncidentTimeline
          :events="events"
          :active-count="activeAlerts"
          :severity="alertSeverity"
          :now="eventsNow"
          :snoozed-until-ms="alertsSnoozedUntilMs"
        />
      </section>

      <!-- Row 3: realtime line charts (live mode only) -->
      <section id="d3-line-charts" v-if="system.live" class="page-section">
        <div class="chart-range-bar">
          <div class="chart-actions-left">
            <button
              type="button"
              class="adapters-toggle"
              :class="{ active: chartsPaused }"
              :aria-pressed="chartsPaused"
              :title="chartsPaused ? 'Resume live charts (Space)' : 'Pause live charts to inspect (Space)'"
              @click="chartsPaused = !chartsPaused"
            >
              <font-awesome-icon :icon="chartsPaused ? 'fa-solid fa-play' : 'fa-solid fa-pause'" />
              <span>{{ chartsPaused ? "Paused" : "Pause" }}</span>
            </button>
            <button
              v-if="hasTempSensors"
              type="button"
              class="adapters-toggle"
              :class="{ active: activeChartMode === 'temps' }"
              :aria-pressed="activeChartMode === 'temps'"
              title="Toggle CPU / GPU charts between utilisation and temperature"
              @click="chartMetricMode = activeChartMode === 'temps' ? 'load' : 'temps'"
            >
              <font-awesome-icon icon="fa-solid fa-temperature-half" />
              <span>{{ activeChartMode === "temps" ? "Temps" : "Load" }}</span>
            </button>
            <button
              type="button"
              class="adapters-toggle"
              title="Export buffered telemetry history as CSV"
              @click="exportCsv"
            >
              <font-awesome-icon icon="fa-solid fa-download" />
              <span>CSV</span>
            </button>
            <button
              v-if="networkInterfaces.length > 0"
              type="button"
              class="adapters-toggle"
              :class="{ active: showAdapters }"
              :aria-expanded="showAdapters"
              @click="showAdapters = !showAdapters"
            >
              <span>Adapters ({{ networkInterfaces.length }})</span>
              <font-awesome-icon
                :icon="showAdapters ? 'fa-solid fa-chevron-up' : 'fa-solid fa-chevron-down'"
                class="adapters-chevron"
              />
            </button>
          </div>
          <div class="chart-actions-right">
            <span class="chart-range-label">Timeframe</span>
            <div
              class="view-toggle btn-group btn-group-sm"
              role="group"
              aria-label="Live chart timeframe"
            >
              <button
                v-for="(w, idx) in CHART_WINDOWS"
                :key="w.ms"
                type="button"
                class="btn chart-range-btn"
                :class="{ active: chartWindowMs === w.ms }"
                :aria-pressed="chartWindowMs === w.ms"
                :title="`${w.label} window (${idx + 1})`"
                @click="chartWindowMs = w.ms"
              >
                {{ w.label }}
              </button>
            </div>
          </div>
        </div>
        <div class="row g-2">
          <div :class="[chartColumn, 'd-flex']">
            <div class="card panel-card flex-fill d-flex flex-column">
              <SectionHeader
                title="Network Traffic"
                :subtitle="`Live in/out · ${chartWindowLabel}`"
                icon="fa-solid fa-tower-broadcast"
              />
              <div class="panel-body p-0 flex-fill d-flex flex-column">
                <NetworkTrafficChart
                  :rx="system.realtime.network?.rx_bytes_per_sec ?? 0"
                  :tx="system.realtime.network?.tx_bytes_per_sec ?? 0"
                  :window-ms="chartWindowMs"
                  :paused="chartsPaused"
                  :get-initial-rx="getNetRxSeed"
                  :get-initial-tx="getNetTxSeed"
                  :seed-version="system.historySeeded"
                />
              </div>
            </div>
          </div>
          <div :class="[chartColumn, 'd-flex']">
            <div class="card panel-card flex-fill d-flex flex-column">
              <SectionHeader
                title="Disk I/O"
                :subtitle="`Live read/write · ${chartWindowLabel}`"
                icon="fa-solid fa-hard-drive"
              />
              <div class="panel-body p-0 flex-fill d-flex flex-column">
                <DiskIoChart
                  :read="system.realtime.disk_io?.read_bytes_per_sec ?? 0"
                  :write="system.realtime.disk_io?.write_bytes_per_sec ?? 0"
                  :read-iops="system.realtime.disk_io?.read_iops ?? 0"
                  :write-iops="system.realtime.disk_io?.write_iops ?? 0"
                  :busy-percent="system.realtime.disk_io?.busy_percent"
                  :avg-await-ms="system.realtime.disk_io?.avg_await_ms"
                  :queue-depth="system.realtime.disk_io?.queue_depth"
                  :window-ms="chartWindowMs"
                  :paused="chartsPaused"
                  :get-initial-read="getDiskReadSeed"
                  :get-initial-write="getDiskWriteSeed"
                  :seed-version="system.historySeeded"
                />
              </div>
            </div>
          </div>
          <div :class="[chartColumn, 'd-flex']">
            <div class="card panel-card flex-fill d-flex flex-column">
              <SectionHeader
                :title="activeChartMode === 'temps' ? 'CPU Temp' : 'CPU Usage'"
                :subtitle="`Last ${chartWindowLabel} · ${activeChartMode === 'temps' ? tempSymbol : '%'}`"
                :icon="activeChartMode === 'temps' ? 'fa-solid fa-temperature-half' : 'fa-solid fa-wave-square'"
              />
              <div class="panel-body p-0 flex-fill d-flex flex-column">
                <RealtimeLineChart
                  :data-point="cpuChartPoint"
                  :band="activeChartMode === 'temps' ? cpuTempBand : bands.cpu"
                  :y-axis-range="activeChartMode === 'temps' ? tempRange : [0, 100]"
                  :unit="activeChartMode === 'temps' ? tempSymbol : '%'"
                  :decimals="0"
                  :window-ms="chartWindowMs"
                  :paused="chartsPaused"
                  :get-initial-points="getCpuSeed"
                  :seed-version="system.historySeeded"
                />
              </div>
            </div>
          </div>
          <div v-if="gpu" :class="[chartColumn, 'd-flex']">
            <div class="card panel-card flex-fill d-flex flex-column">
              <SectionHeader
                :title="activeChartMode === 'temps' ? 'GPU Temp' : 'GPU Usage'"
                :subtitle="`Last ${chartWindowLabel} · ${activeChartMode === 'temps' ? tempSymbol : '%'}`"
                :icon="activeChartMode === 'temps' ? 'fa-solid fa-temperature-half' : 'fa-solid fa-gpu-card'"
              />
              <div class="panel-body p-0 flex-fill d-flex flex-column">
                <RealtimeLineChart
                  :data-point="gpuChartPoint"
                  :band="activeChartMode === 'temps' ? gpuTempBand : bands.gpu"
                  :y-axis-range="activeChartMode === 'temps' ? tempRange : [0, 100]"
                  :unit="activeChartMode === 'temps' ? tempSymbol : '%'"
                  :decimals="0"
                  :window-ms="chartWindowMs"
                  :paused="chartsPaused"
                  :get-initial-points="getGpuSeed"
                  :seed-version="system.historySeeded"
                />
              </div>
            </div>
          </div>
          <div :class="[chartColumn, 'd-flex']">
            <div class="card panel-card flex-fill d-flex flex-column">
              <SectionHeader
                title="Memory Usage"
                :subtitle="`System total · ${chartWindowLabel} · GiB`"
                icon="fa-solid fa-wave-square"
              />
              <div class="panel-body p-0 flex-fill d-flex flex-column">
                <RealtimeLineChart
                  :data-point="system.realtime.mem.used"
                  :band="bands.memory"
                  :y-axis-range="[0, memAxisMax]"
                  unit="GiB"
                  :decimals="1"
                  :window-ms="chartWindowMs"
                  :paused="chartsPaused"
                  :get-initial-points="getMemSeed"
                  :seed-version="system.historySeeded"
                />
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Expandable network adapters table (live and static modes) -->
      <section v-if="showAdapters && networkInterfaces.length > 0" id="network-adapters" class="page-section">
        <div class="card panel-card">
          <SectionHeader
            title="Network Adapters"
            subtitle="Per-interface live throughput, link speed & drops"
            icon="fa-solid fa-network-wired"
          />
          <div class="panel-body p-0">
            <div class="table-responsive">
              <table class="adapter-table">
                <thead>
                  <tr>
                    <th>Interface</th>
                    <th class="num">Link</th>
                    <th class="num">Download</th>
                    <th class="num">Upload</th>
                    <th class="num">Drops (In / Out)</th>
                    <th class="num">Errors (In / Out)</th>
                  </tr>
                </thead>
                <tbody>
                  <tr v-for="iface in networkInterfaces" :key="iface.name">
                    <td class="iface-name">{{ iface.name }}</td>
                    <td class="num">{{ formatLinkSpeed(iface.speed_mbps) }}</td>
                    <td class="num rx-col">↓ {{ rateText(iface.rx_bytes_per_sec) }}</td>
                    <td class="num tx-col">↑ {{ rateText(iface.tx_bytes_per_sec) }}</td>
                    <td class="num" :class="{ 'warn-count': iface.dropin + iface.dropout > 0 }">
                      {{ iface.dropin }} / {{ iface.dropout }}
                    </td>
                    <td class="num" :class="{ 'crit-count': iface.error_in + iface.error_out > 0 }">
                      {{ iface.error_in }} / {{ iface.error_out }}
                    </td>
                  </tr>
                </tbody>
              </table>
            </div>
          </div>
        </div>
      </section>

      <!-- Row 4: top processes (wide) + storage breakdown -->
      <section id="processes-and-storage" class="page-section">
        <div class="row g-2">
          <div class="col-sm-12 col-lg-8 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Top Processes"
                :subtitle="processesSubtitle"
                icon="fa-solid fa-list-ul"
              >
                <template #right>
                  <div class="process-controls">
                    <div
                      class="view-toggle btn-group btn-group-sm"
                      role="group"
                      aria-label="Top processes metric"
                    >
                      <button
                        type="button"
                        class="btn metric-toggle-btn"
                        :class="{ active: processesMetric === 'mem' }"
                        :aria-pressed="processesMetric === 'mem'"
                        @click="selectedProcessMetric = 'mem'"
                      >
                        Memory
                      </button>
                      <button
                        type="button"
                        class="btn metric-toggle-btn"
                        :class="{ active: processesMetric === 'cpu' }"
                        :aria-pressed="processesMetric === 'cpu'"
                        @click="selectedProcessMetric = 'cpu'"
                      >
                        CPU
                      </button>
                      <button
                        v-if="hasGpuProcesses"
                        type="button"
                        class="btn metric-toggle-btn"
                        :class="{ active: processesMetric === 'gpu' }"
                        :aria-pressed="processesMetric === 'gpu'"
                        @click="selectedProcessMetric = 'gpu'"
                      >
                        GPU
                      </button>
                    </div>
                    <div
                      class="view-toggle btn-group btn-group-sm"
                      role="group"
                      aria-label="Top processes view"
                    >
                      <button
                        type="button"
                        class="btn"
                        :class="{ active: processesView === 'charts' }"
                        :aria-pressed="processesView === 'charts'"
                        title="Charts view"
                        @click="processesView = 'charts'"
                      >
                        <font-awesome-icon icon="fa-solid fa-chart-pie" />
                      </button>
                      <button
                        type="button"
                        class="btn"
                        :class="{ active: processesView === 'table' }"
                        :aria-pressed="processesView === 'table'"
                        title="Table view"
                        @click="processesView = 'table'"
                      >
                        <font-awesome-icon icon="fa-solid fa-table-list" />
                      </button>
                    </div>
                  </div>
                </template>
              </SectionHeader>
              <div class="panel-body">
                <div
                  v-if="processesView === 'charts'"
                  class="row align-items-center g-2"
                >
                  <div class="col-sm-12 col-md-6 col-lg-8">
                    <BarChart
                      id="processes"
                      :series="
                        system.formatBarChartDataForSystem(
                          processesData,
                          processesMetric,
                          processChartDivisor,
                        )
                      "
                      :unit="processChartUnit"
                      sort-key="data"
                      sort-order="desc"
                    />
                  </div>
                  <div class="col-sm-12 col-md-6 col-lg-4">
                    <PieChart
                      id="system-processes"
                      :unit="processChartUnit"
                      :series="
                        system.formatPieChartDataForProcesses(
                          processesData,
                          processesMetric,
                          processChartDivisor,
                        )
                      "
                    />
                  </div>
                </div>
                <DataTable
                  v-else
                  :data="processesData"
                  :sort-key="processesMetric"
                  sort-order="desc"
                />
              </div>
            </div>
          </div>
          <div class="col-sm-12 col-lg-4 d-flex">
            <div class="card panel-card flex-fill">
              <SectionHeader
                title="Storage"
                subtitle="Mounted partitions"
                icon="fa-solid fa-hard-drive"
              />
              <div class="panel-body">
                <DiskList
                  :thresholds="system.usageThresholds"
                  :temp-thresholds="system.tempThresholds"
                  :temp-unit="tempUnit.unit"
                  :disks="
                    system.live && system.realtime.disks?.length
                      ? system.realtime.disks
                      : (system.data.disks ?? [])
                  "
                />
              </div>
            </div>
          </div>
        </div>
      </section>
    </div>
  </Transition>
</template>

<style scoped>
@media (max-width: 575.98px) {
  .dashboard-root { padding-top: 1rem !important; padding-bottom: 1rem !important; }
}

/* Compact gauge row inside the row-2 "System Resources" panel.
   Three gauges (four with a GPU) share the panel-body horizontally; each
   cell is a CSS container so gauge-value text scales fluidly with the
   gauge size. */
.resource-gauges-body {
  display: flex;
  flex-direction: row;
  align-items: stretch;
  justify-content: space-around;
  gap: 0.4rem;
  height: 100%;
}
.resource-gauge-cell {
  flex: 1 1 0;
  display: flex;
  align-items: center;
  justify-content: center;
  min-width: 0;
}
.resource-gauge-cell :deep(.gauge-svg-wrap) {
  max-width: 130px;
}

/* Live charts toolbar & timeframe selector */
.chart-range-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 0.5rem;
  margin-bottom: 0.4rem;
}
.chart-actions-left,
.chart-actions-right {
  display: inline-flex;
  align-items: center;
  gap: 0.45rem;
  flex-wrap: wrap;
}
.chart-range-label {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.14em;
  text-transform: uppercase;
  color: var(--text-muted);
}
.chart-range-btn,
.metric-toggle-btn {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.08em;
  text-transform: uppercase;
}
.process-controls {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  flex-wrap: wrap;
}

/* View toggle in the Top Processes panel header */
.view-toggle .btn {
  background: var(--bg-surface);
  color: var(--text-secondary);
  border: 1px solid var(--border-default);
  padding: 0.25rem 0.55rem;
  line-height: 1;
  position: relative;
  z-index: 1;
}
.view-toggle .btn + .btn {
  border-left: none;
}
.view-toggle .btn:hover {
  background: var(--bg-hover);
  color: var(--text-primary);
}
.view-toggle .btn.active {
  background: var(--accent-muted);
  color: var(--accent-ink);
  border-color: var(--border-accent);
}
.view-toggle .btn:focus-visible {
  outline: 2px solid var(--accent-ink);
  outline-offset: 2px;
  z-index: 2;
}

.adapters-toggle {
  display: inline-flex;
  align-items: center;
  gap: 0.35rem;
  border: 1px solid var(--border-default);
  background: var(--bg-surface);
  color: var(--text-secondary);
  border-radius: 6px;
  padding: 0.2rem 0.5rem;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.06em;
  text-transform: uppercase;
  white-space: nowrap;
  cursor: pointer;
}
.adapters-toggle:hover {
  background: var(--bg-hover);
  color: var(--text-primary);
}
.adapters-toggle.active {
  background: var(--accent-muted);
  color: var(--accent-ink);
  border-color: var(--border-accent);
}
.adapters-toggle:focus-visible {
  outline: 2px solid var(--accent-ink);
  outline-offset: 2px;
}
.adapters-chevron { font-size: 9px; }
.header-actions {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.alert-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}
.adapters-toggle.alert-pill-warn {
  color: var(--status-warn);
  border-color: color-mix(in srgb, var(--status-warn) 45%, transparent);
  background: color-mix(in srgb, var(--status-warn) 10%, transparent);
}
.adapters-toggle.alert-pill-crit {
  color: var(--status-crit);
  border-color: color-mix(in srgb, var(--status-crit) 45%, transparent);
  background: color-mix(in srgb, var(--status-crit) 12%, transparent);
}

.adapter-table {
  width: 100%;
  border-collapse: collapse;
  font-size: var(--fs-caption);
  font-variant-numeric: tabular-nums;
}
.adapter-table th {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: var(--fs-micro);
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.1em;
  color: var(--text-muted);
  padding: 0.5rem 0.85rem;
  border-bottom: 1px solid var(--border-subtle);
  text-align: left;
  white-space: nowrap;
}
.adapter-table td {
  padding: 0.45rem 0.85rem;
  border-bottom: 1px solid var(--border-subtle);
  color: var(--text-secondary);
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  white-space: nowrap;
}
.adapter-table tbody tr:last-child td { border-bottom: none; }
.adapter-table .iface-name {
  font-family: "Lato", system-ui, sans-serif;
  font-weight: 600;
  color: var(--text-primary);
}
.adapter-table .num { text-align: right; }
.adapter-table .rx-col { color: var(--accent-ink); }
.adapter-table .tx-col { color: var(--accent-compare); }
.adapter-table .warn-count { color: var(--status-warn); font-weight: 600; }
.adapter-table .crit-count { color: var(--status-crit); font-weight: 600; }
</style>
