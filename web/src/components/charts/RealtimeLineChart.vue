<script setup lang="ts">
import * as d3 from "d3";
import { ref, computed, onMounted, onUnmounted, watch } from "vue";
import { useResizeObserver } from "@/utilities/resize-observer";
import { frameLoop, type FrameLoop } from "@/utilities/frame-loop";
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

import type { UsageBand } from "@/utilities/usage";

const props = withDefaults(
  defineProps<{
    dataPoint: number;
    yAxisRange: number[];
    band?: UsageBand;
    unit?: string;
    decimals?: number;
    windowMs?: number;
    initialPoints?: RealtimeDataPoint[];
    getInitialPoints?: () => RealtimeDataPoint[];
    seedVersion?: number;
  }>(),
  {
    band: "normal",
    unit: "",
    decimals: 1,
    windowMs: 30_000,
    seedVersion: 0,
  },
);

const TREND = "var(--accent-ink)";

const svgRef = ref<SVGSVGElement | null>(null);
const { resizeRef, resizeState } = useResizeObserver();

const liveValue = ref(0);
const formattedLive = computed(() => liveValue.value.toFixed(props.decimals));

const uid = `rt-${Math.random().toString(36).slice(2, 9)}`;

let sampleTimerId: number | null = null;
let mountFrameId: number | null = null;
let loop: FrameLoop | null = null;
let data: RealtimeDataPoint[] = [];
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
  data = seedSeries(
    props.getInitialPoints?.() ?? props.initialPoints,
    Date.now(),
    windowMs,
    sampleMs,
  );

  const margin = { top: 34, bottom: 28, left: 34, right: 10 };
  const width = resizeState.dimensions.width - margin.left - margin.right;
  const height = resizeState.dimensions.height - margin.top - margin.bottom;
  if (width <= 0 || height <= 0) return;

  const defs = svg.append("defs");

  const areaGrad = defs
    .append("linearGradient")
    .attr("id", `${uid}-area`)
    .attr("x1", "0")
    .attr("y1", "0")
    .attr("x2", "0")
    .attr("y2", "1");
  areaGrad
    .append("stop")
    .attr("offset", "0%")
    .attr("stop-color", TREND)
    .attr("stop-opacity", 0.16);
  areaGrad
    .append("stop")
    .attr("offset", "100%")
    .attr("stop-color", TREND)
    .attr("stop-opacity", 0);

  defs
    .append("clipPath")
    .attr("id", `${uid}-clip`)
    .append("rect")
    .attr("x", 0)
    .attr("y", 0)
    .attr("width", width)
    .attr("height", height);

  const g = svg
    .append("g")
    .attr("transform", `translate(${margin.left}, ${margin.top})`);

  const timeScale = d3.scaleTime().range([0, width]);
  const valueScale = d3
    .scaleLinear()
    .domain(props.yAxisRange)
    .range([height, 0]);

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

  g.append("g")
    .attr("class", "y axis axis--y rt-axis")
    .call(
      d3
        .axisLeft(valueScale)
        .ticks(4)
        .tickSizeInner(-width)
        .tickSizeOuter(0)
        .tickPadding(8),
    );

  // Custom x-axis: wall-clock-aligned tick times that we reposition every frame
  // for smooth scrolling, with edge-distance opacity fade so ticks don't pop in
  // or out at the boundaries.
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

    const enter = sel
      .enter()
      .append("g")
      .attr("class", "rt-tick");
    enter.append("line").attr("y1", 0).attr("y2", -height);
    enter
      .append("text")
      .attr("y", 14)
      .attr("text-anchor", "middle")
      .attr("dominant-baseline", "hanging");

    const merged = enter.merge(sel);
    merged.attr(
      "transform",
      (d) => `translate(${timeScale(d)}, 0)`,
    );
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

  const areaPath = paths.append("path").attr("fill", `url(#${uid}-area)`);

  const linePath = paths
    .append("path")
    .attr("fill", "none")
    .attr("stroke", TREND)
    .attr("stroke-width", 2)
    .attr("stroke-linecap", "round")
    .attr("stroke-linejoin", "round");

  const headHalo = g
    .append("circle")
    .attr("r", 7)
    .attr("fill", TREND)
    .attr("opacity", 0.25)
    .style("display", "none");

  const head = g
    .append("circle")
    .attr("r", 3.5)
    .attr("fill", "#ffffff")
    .attr("stroke", TREND)
    .attr("stroke-width", 1.5)
    .style("display", "none");

  const minStepMs = renderMinStepMs(windowMs, width);
  const maxVertices = Math.max(120, Math.ceil(width * 1.5));
  let dirty = true;
  let lastDrawAt = -Infinity;

  const sample = () => {
    const now = Date.now();
    const cutoff = now - (windowMs + sampleMs * 4);
    pushOrUpdateSample(data, now, props.dataPoint, cutoff);
    liveValue.value = props.dataPoint;
    dirty = true;
  };

  const render = () => {
    const now = Date.now();
    if (minStepMs > 0 && !dirty && now - lastDrawAt < minStepMs) return;
    dirty = false;
    lastDrawAt = now;
    timeScale.domain([now - windowMs, now]);

    // Temporarily push a synthetic point at "now" so the line reaches the
    // right edge between samples without copying the whole array each frame.
    const appended = data.length > 0 && data[data.length - 1].time < now - 8;
    if (appended) data.push({ time: now, value: props.dataPoint });

    if (data.length >= 2) {
      const plotted = decimatePoints(data, maxVertices);
      linePath.attr("d", line(plotted));
      areaPath.attr("d", area(plotted));

      const last = plotted[plotted.length - 1];
      const lx = timeScale(last.time);
      const ly = valueScale(last.value);
      head.style("display", null).attr("cx", lx).attr("cy", ly);
      headHalo.style("display", null).attr("cx", lx).attr("cy", ly);
    }

    if (appended) data.pop();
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

// Redraw on resize, memory range discovery, timeframe switch, or history seed.
watch(
  () => [
    resizeState.dimensions.width,
    resizeState.dimensions.height,
    props.yAxisRange.join(","),
    props.windowMs,
    props.seedVersion,
  ],
  () => draw(),
);

onUnmounted(() => {
  unmounted = true;
  teardown();
});
</script>

<template>
  <div class="realtime-line-wrapper" ref="resizeRef">
    <div
      class="rt-readout"
      :class="`usage-${band}`"
      :title="`Utilisation: ${band}`"
    >
      <span class="rt-pulse"></span>
      <span class="rt-value">{{ formattedLive }}</span>
      <span class="rt-unit">{{ unit }}</span>
    </div>
    <svg ref="svgRef"></svg>
  </div>
</template>

<style scoped>
.realtime-line-wrapper {
  position: relative;
  width: 100%;
  /* Fill the panel-body when the card is stretched (flex-fill column);
     otherwise fall back to the 180px floor so non-flex contexts still
     render at a sensible size. */
  height: 100%;
  min-height: 180px;
}
.realtime-line-wrapper svg {
  height: 100%;
  width: 100%;
  display: block;
  overflow: visible;
}

.rt-readout {
  color: var(--usage-tone);
  position: absolute;
  top: 0.6rem;
  right: 0.9rem;
  display: inline-flex;
  align-items: baseline;
  gap: 0.45rem;
  font-family: "Lato", system-ui, sans-serif;
  font-weight: 200;
  font-size: 1.4rem;
  line-height: 1;
  letter-spacing: -0.01em;
  z-index: 1;
}
.rt-pulse {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  align-self: center;
  background: currentColor;
}
.rt-value {
  font-variant-numeric: tabular-nums;
}
.rt-unit {
  font-size: 0.7rem;
  font-weight: 400;
  opacity: 0.7;
  letter-spacing: 0.06em;
}



/* d3 axis styling — subtle, no spine, dashed grid */
:deep(.rt-axis path.domain) {
  stroke: none;
}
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

body[data-theme="dark"] .realtime-line-wrapper :deep(.rt-axis line) {
  stroke: var(--border-default);
}
body[data-theme="dark"] .realtime-line-wrapper :deep(.rt-axis text) {
  fill: var(--text-muted);
}
</style>
