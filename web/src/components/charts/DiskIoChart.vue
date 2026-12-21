<script setup lang="ts">
import * as d3 from "d3";
import { ref, computed, onMounted, onUnmounted, watch } from "vue";
import { useResizeObserver } from "@/utilities/resize-observer";
import { formatRate } from "@/utilities/format-rate";
import { easeToward, frameLoop, type FrameLoop } from "@/utilities/frame-loop";
import {
  decimatePoints,
  pushOrUpdateSample,
  renderMinStepMs,
  sampleIntervalMs,
  seedSeries,
  tickFormatSpec,
  tickStepMs,
} from "@/utilities/chart-window";
import type { RealtimeDataPoint } from "@/interfaces/ChartRegistry";

const props = withDefaults(
  defineProps<{
    read: number;
    write: number;
    readIops: number;
    writeIops: number;
    busyPercent?: number;
    avgAwaitMs?: number;
    queueDepth?: number;
    windowMs?: number;
    initialRead?: RealtimeDataPoint[];
    initialWrite?: RealtimeDataPoint[];
    getInitialRead?: () => RealtimeDataPoint[];
    getInitialWrite?: () => RealtimeDataPoint[];
    seedVersion?: number;
  }>(),
  {
    windowMs: 30_000,
    seedVersion: 0,
  },
);

const READ_TONE = "var(--accent-ink)";
const WRITE_TONE = "var(--accent-compare)";

const KB = 1024;
const MB = 1024 * 1024;
const MIN_Y = 64 * KB;

const liveRead = ref(0);
const liveWrite = ref(0);
const fmtRead = computed(() => formatRate(liveRead.value));
const fmtWrite = computed(() => formatRate(liveWrite.value));
const saturationSummary = computed(() => {
  const parts: string[] = [];
  if (typeof props.busyPercent === "number" && Number.isFinite(props.busyPercent)) {
    parts.push(`${Math.round(props.busyPercent)}% busy`);
  }
  if (typeof props.avgAwaitMs === "number" && Number.isFinite(props.avgAwaitMs) && props.avgAwaitMs > 0) {
    parts.push(`${props.avgAwaitMs.toFixed(1)} ms`);
  }
  if (typeof props.queueDepth === "number" && Number.isFinite(props.queueDepth) && props.queueDepth > 0) {
    parts.push(`Q${Math.round(props.queueDepth)}`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
});
const saturationTone = computed(() => {
  const b = props.busyPercent ?? 0;
  if (b >= 90) return "crit";
  if (b >= 75) return "warn";
  return "";
});

const svgRef = ref<SVGSVGElement | null>(null);
const { resizeRef, resizeState } = useResizeObserver();

const uid = `dio-${Math.random().toString(36).slice(2, 9)}`;

let sampleTimerId: number | null = null;
let mountFrameId: number | null = null;
let loop: FrameLoop | null = null;
let readData: RealtimeDataPoint[] = [];
let writeData: RealtimeDataPoint[] = [];
let unmounted = false;

const teardown = () => {
  if (mountFrameId !== null) {
    cancelAnimationFrame(mountFrameId);
    mountFrameId = null;
  }
  loop?.stop();
  loop = null;
  if (sampleTimerId !== null) clearInterval(sampleTimerId);
  sampleTimerId = null;
};

const draw = () => {
  teardown();
  if (unmounted || !svgRef.value) return;
  const svg = d3.select(svgRef.value);
  svg.selectAll("*").remove();
  const windowMs = Math.max(5_000, props.windowMs ?? 30_000);
  const sampleMs = sampleIntervalMs(windowMs);
  const seededAt = Date.now();
  readData = seedSeries(
    props.getInitialRead?.() ?? props.initialRead,
    seededAt,
    windowMs,
    sampleMs,
  );
  writeData = seedSeries(
    props.getInitialWrite?.() ?? props.initialWrite,
    seededAt,
    windowMs,
    sampleMs,
  );

  const margin = { top: 48, bottom: 28, left: 54, right: 10 };
  const width = resizeState.dimensions.width - margin.left - margin.right;
  const height = resizeState.dimensions.height - margin.top - margin.bottom;
  if (width <= 0 || height <= 0) return;

  const defs = svg.append("defs");

  const makeAreaGrad = (id: string, colour: string) => {
    const g = defs
      .append("linearGradient")
      .attr("id", id)
      .attr("x1", "0").attr("y1", "0").attr("x2", "0").attr("y2", "1");
    g.append("stop").attr("offset", "0%").attr("stop-color", colour).attr("stop-opacity", 0.16);
    g.append("stop").attr("offset", "100%").attr("stop-color", colour).attr("stop-opacity", 0);
  };
  makeAreaGrad(`${uid}-read-area`, READ_TONE);

  defs
    .append("clipPath")
    .attr("id", `${uid}-clip`)
    .append("rect")
    .attr("x", 0).attr("y", 0).attr("width", width).attr("height", height);

  const g = svg
    .append("g")
    .attr("transform", `translate(${margin.left}, ${margin.top})`);

  const timeScale = d3.scaleTime().range([0, width]);
  const valueScale = d3.scaleLinear().domain([0, MIN_Y]).range([height, 0]);

  const line = d3
    .line<RealtimeDataPoint>()
    .curve(d3.curveMonotoneX)
    .x((d) => timeScale(d.time))
    .y((d) => valueScale(d.value));

  const area = d3
    .area<RealtimeDataPoint>()
    .curve(d3.curveMonotoneX)
    .x((d) => timeScale(d.time))
    .y0(height)
    .y1((d) => valueScale(d.value));

  const yAxisG = g.append("g").attr("class", "y axis axis--y rt-axis");

  const fmtAxisVal = (v: d3.NumberValue) => {
    const n = Number(v);
    if (n >= MB) return `${(n / MB).toFixed(n >= 10 * MB ? 0 : 1)} MB/s`;
    if (n >= KB) return `${(n / KB).toFixed(0)} KB/s`;
    return `${n}`;
  };

  const renderYAxis = () => {
    yAxisG.call(
      d3
        .axisLeft(valueScale)
        .ticks(4)
        .tickFormat(fmtAxisVal)
        .tickSizeInner(-width)
        .tickSizeOuter(0)
        .tickPadding(8),
    );
  };
  renderYAxis();

  const xAxisG = g
    .append("g")
    .attr("transform", `translate(0, ${height})`)
    .attr("class", "x axis rt-axis");

  const TICK_STEP_MS = tickStepMs(windowMs, width);
  const TICK_FADE_PX = 32;
  const fmtTick = d3.timeFormat(tickFormatSpec(windowMs));

  const renderXAxis = (now: number) => {
    const startBound = now - windowMs - TICK_STEP_MS;
    const endBound = now + TICK_STEP_MS;
    const ticks: number[] = [];
    let t = Math.ceil(startBound / TICK_STEP_MS) * TICK_STEP_MS;
    for (; t <= endBound; t += TICK_STEP_MS) ticks.push(t);

    const sel = xAxisG
      .selectAll<SVGGElement, number>("g.rt-tick")
      .data(ticks, (d) => String(d));

    sel.exit().remove();

    const enter = sel.enter().append("g").attr("class", "rt-tick");
    enter.append("line").attr("y1", 0).attr("y2", -height);
    enter
      .append("text")
      .attr("y", 14)
      .attr("text-anchor", "middle")
      .attr("dominant-baseline", "hanging");

    const merged = enter.merge(sel);
    merged.attr("transform", (d) => `translate(${timeScale(d)}, 0)`);
    merged.select("text").text((d) => fmtTick(new Date(d)));
    merged.style("opacity", (d) => {
      const x = timeScale(d);
      if (x < TICK_FADE_PX) return Math.max(0, x / TICK_FADE_PX);
      if (x > width - TICK_FADE_PX)
        return Math.max(0, (width - x) / TICK_FADE_PX);
      return 1;
    });
  };

  const paths = g
    .append("g")
    .attr("class", "paths")
    .attr("clip-path", `url(#${uid}-clip)`);

  const readArea = paths.append("path").attr("fill", `url(#${uid}-read-area)`);

  const readLine = paths
    .append("path")
    .attr("fill", "none")
    .attr("stroke", READ_TONE)
    .attr("stroke-width", 2)
    .attr("stroke-linecap", "round")
    .attr("stroke-linejoin", "round");
  const writeLine = paths
    .append("path")
    .attr("fill", "none")
    .attr("stroke", WRITE_TONE)
    .attr("stroke-dasharray", "4 4")
    .attr("stroke-width", 2)
    .attr("stroke-linecap", "round")
    .attr("stroke-linejoin", "round");

  const minStepMs = renderMinStepMs(windowMs, width);
  const maxVertices = Math.max(120, Math.ceil(width * 1.5));
  let dirty = true;
  let lastDrawAt = -Infinity;

  const sample = () => {
    const now = Date.now();
    const cutoff = now - (windowMs + sampleMs * 4);
    pushOrUpdateSample(readData, now, props.read, cutoff);
    pushOrUpdateSample(writeData, now, props.write, cutoff);
    liveRead.value = props.read;
    liveWrite.value = props.write;
    dirty = true;
  };

  let lastDomainMax = MIN_Y;
  let renderedAt = 0;

  const render = () => {
    const now = Date.now();
    if (minStepMs > 0 && !dirty && now - lastDrawAt < minStepMs) return;
    dirty = false;
    lastDrawAt = now;
    timeScale.domain([now - windowMs, now]);

    const appended = readData.length > 0 && readData[readData.length - 1].time < now - 8;
    if (appended) {
      readData.push({ time: now, value: props.read });
      writeData.push({ time: now, value: props.write });
    }

    const visibleStart = now - windowMs;
    let observedMax = MIN_Y;
    for (const d of readData) if (d.time >= visibleStart && d.value > observedMax) observedMax = d.value;
    for (const d of writeData) if (d.time >= visibleStart && d.value > observedMax) observedMax = d.value;
    const targetMax = observedMax * 1.2;
    const newMax = easeToward(lastDomainMax, targetMax, now - renderedAt);
    renderedAt = now;
    if (Math.abs(newMax - lastDomainMax) / lastDomainMax > 0.005) {
      lastDomainMax = newMax;
      valueScale.domain([0, lastDomainMax]);
      renderYAxis();
    }

    if (readData.length >= 2) {
      const plottedRead = decimatePoints(readData, maxVertices);
      readLine.attr("d", line(plottedRead));
      readArea.attr("d", area(plottedRead));
    }
    if (writeData.length >= 2) {
      const plottedWrite = decimatePoints(writeData, maxVertices);
      writeLine.attr("d", line(plottedWrite));
    }

    if (appended) {
      readData.pop();
      writeData.pop();
    }

    renderXAxis(now);
  };

  sample();
  render();
  sampleTimerId = window.setInterval(sample, sampleMs);
  loop = frameLoop(svgRef.value!, render);
};

onMounted(() => {
  mountFrameId = requestAnimationFrame(() => {
    mountFrameId = null;
    draw();
  });
});

watch(
  () => [resizeState.dimensions.width, resizeState.dimensions.height, props.windowMs, props.seedVersion],
  () => draw(),
);

onUnmounted(() => {
  unmounted = true;
  teardown();
});
</script>

<template>
  <div class="dio-chart-wrapper" ref="resizeRef">
    <div class="dio-readout">
      <span
        class="dio-readout-row"
        :style="{ color: READ_TONE }"
      >
        <font-awesome-icon icon="fa-solid fa-arrow-down" class="arrow" aria-hidden="true" />
        <span class="label">READ</span>
        <span class="value">{{ fmtRead.value }}</span>
        <span class="unit">{{ fmtRead.unit }}</span>
        <span class="iops">{{ readIops }} IOPS</span>
      </span>
      <span
        class="dio-readout-row"
        :style="{ color: WRITE_TONE }"
      >
        <font-awesome-icon icon="fa-solid fa-arrow-up" class="arrow" aria-hidden="true" />
        <span class="label">WRITE</span>
        <span class="value">{{ fmtWrite.value }}</span>
        <span class="unit">{{ fmtWrite.unit }}</span>
        <span class="iops">{{ writeIops }} IOPS</span>
      </span>
      <span
        v-if="saturationSummary"
        class="dio-saturation"
        :class="saturationTone && `sat-${saturationTone}`"
      >{{ saturationSummary }}</span>
    </div>
    <svg ref="svgRef"></svg>
  </div>
</template>

<style scoped>
.dio-chart-wrapper {
  position: relative;
  width: 100%;
  height: 100%;
  min-height: 180px;
}
.dio-chart-wrapper > svg {
  height: 100%;
  width: 100%;
  display: block;
  overflow: visible;
}

.dio-readout {
  position: absolute;
  top: 0.6rem;
  right: 0.9rem;
  display: flex;
  flex-direction: column;
  gap: 0.2rem;
  align-items: flex-end;
  z-index: 1;
  pointer-events: none;
  font-family: "Lato", system-ui, sans-serif;
  font-weight: 200;
  letter-spacing: -0.01em;
  line-height: 1;
}
.dio-readout-row {
  display: inline-flex;
  align-items: baseline;
  gap: 0.45rem;
  font-size: 1.1rem;
}
.dio-readout-row .arrow {
  font-size: 0.75rem;
  align-self: center;
}
.dio-readout-row .label {
  font-size: 0.65rem;
  font-weight: 700;
  letter-spacing: 0.12em;
  align-self: center;
}
.dio-readout-row .value { font-variant-numeric: tabular-nums; }
.dio-readout-row .unit {
  font-size: 0.65rem;
  font-weight: 400;
  opacity: 0.7;
  letter-spacing: 0.06em;
}
.dio-readout-row .iops {
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.08em;
  opacity: 0.65;
  margin-left: 0.25rem;
}
.dio-saturation {
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 0.6rem;
  font-weight: 600;
  letter-spacing: 0.06em;
  color: var(--text-muted);
  font-variant-numeric: tabular-nums;
}
.dio-saturation.sat-warn { color: var(--status-warn); }
.dio-saturation.sat-crit { color: var(--status-crit); }

:deep(.rt-axis path.domain) { stroke: none; }
:deep(.rt-axis line) {
  stroke: var(--border-default);
  stroke-dasharray: 2 4;
  shape-rendering: crispEdges;
}
:deep(.rt-axis text) {
  fill: var(--text-muted);
  font-family: "Lato", system-ui, sans-serif;
  font-size: 10px;
  letter-spacing: 0.04em;
}

body[data-theme="dark"] .dio-chart-wrapper :deep(.rt-axis line) {
  stroke: var(--border-default);
}
body[data-theme="dark"] .dio-chart-wrapper :deep(.rt-axis text) {
  fill: var(--text-muted);
}
</style>
