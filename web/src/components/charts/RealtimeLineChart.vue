<script setup lang="ts">
import * as d3 from "d3";
import { ref, computed, onMounted, onUnmounted, watch } from "vue";
import { useResizeObserver } from "@/utilities/resize-observer";
import { frameLoop, type FrameLoop } from "@/utilities/frame-loop";
import {
  decimatePoints,
  formatHoverTime,
  nearestPoint,
  pushOrUpdateSample,
  renderMinStepMs,
  sampleIntervalMs,
  seedSeries,
  tickFormatSpec,
  tickStepMs,
  windowSummary,
} from "@/utilities/chart-window";
import type { RealtimeDataPoint } from "@/interfaces/ChartRegistry";

import type { UsageBand } from "@/utilities/usage";

const props = withDefaults(
  defineProps<{
    dataPoint: number | null;
    yAxisRange: number[];
    band?: UsageBand;
    unit?: string;
    decimals?: number;
    windowMs?: number;
    paused?: boolean;
    initialPoints?: RealtimeDataPoint[];
    getInitialPoints?: () => RealtimeDataPoint[];
    seedVersion?: number;
  }>(),
  {
    band: "normal",
    unit: "",
    decimals: 1,
    windowMs: 30_000,
    paused: false,
    seedVersion: 0,
  },
);

const TREND = "var(--accent-ink)";

const svgRef = ref<SVGSVGElement | null>(null);
const { resizeRef, resizeState } = useResizeObserver();

const liveValue = ref<number | null>(null);
const formattedLive = computed(() =>
  liveValue.value === null ? "n/a" : liveValue.value.toFixed(props.decimals),
);
const statsText = ref("");

const uid = `rt-${Math.random().toString(36).slice(2, 9)}`;

let sampleTimerId: number | null = null;
let mountFrameId: number | null = null;
let loop: FrameLoop | null = null;
let data: RealtimeDataPoint[] = [];
let unmounted = false;
let frozenAt: number | null = null;
let renderAt: ((now: number) => void) | null = null;

const teardown = () => {
  if (mountFrameId !== null) {
    cancelAnimationFrame(mountFrameId);
    mountFrameId = null;
  }
  loop?.stop();
  loop = null;
  if (sampleTimerId !== null) clearInterval(sampleTimerId);
  sampleTimerId = null;
  renderAt = null;
};

const draw = () => {
  teardown();
  if (unmounted || !svgRef.value) return;
  const svg = d3.select(svgRef.value);
  svg.selectAll("*").remove();
  const windowMs = Math.max(5_000, props.windowMs ?? 30_000);
  const sampleMs = sampleIntervalMs(windowMs);
  const anchorNow = props.paused ? (frozenAt ?? Date.now()) : Date.now();
  data = seedSeries(
    props.getInitialPoints?.() ?? props.initialPoints,
    anchorNow,
    windowMs,
    sampleMs,
  );

  const margin = { top: 8, bottom: 22, left: 34, right: 10 };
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
    .range([height, 0])
    .clamp(true);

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

  // Hover inspection crosshair and compact SVG tooltip (zero Vue updates).
  const hoverG = g
    .append("g")
    .attr("class", "chart-crosshair")
    .style("display", "none")
    .style("pointer-events", "none");
  const hoverLine = hoverG
    .append("line")
    .attr("class", "crosshair-line")
    .attr("y1", 0)
    .attr("y2", height);
  const hoverDot = hoverG
    .append("circle")
    .attr("r", 3.5)
    .attr("fill", "var(--bg-surface)")
    .attr("stroke", TREND)
    .attr("stroke-width", 2);
  const tipG = hoverG.append("g").attr("class", "crosshair-tip");
  const tipBox = tipG
    .append("rect")
    .attr("rx", 4)
    .attr("ry", 4)
    .attr("height", 32)
    .attr("width", 96);
  const tipTime = tipG.append("text").attr("class", "tip-time").attr("x", 7).attr("y", 12);
  const tipVal = tipG.append("text").attr("class", "tip-val").attr("x", 7).attr("y", 25);

  const hitRect = g
    .append("rect")
    .attr("class", "chart-hit")
    .attr("x", 0)
    .attr("y", 0)
    .attr("width", width)
    .attr("height", height)
    .attr("fill", "transparent")
    .style("cursor", "crosshair");

  const minStepMs = renderMinStepMs(windowMs, width);
  const maxVertices = Math.max(120, Math.ceil(width * 1.5));
  let dirty = true;
  let lastDrawAt = -Infinity;

  const updateSummary = (now: number) => {
    const s = windowSummary(data, now - windowMs, now);
    if (!s) {
      statsText.value = "";
      return;
    }
    const suffix = props.unit ? (props.unit === "%" ? "%" : ` ${props.unit}`) : "";
    statsText.value = `avg ${s.avg.toFixed(props.decimals)} · peak ${s.peak.toFixed(props.decimals)}${suffix}`;
  };

  const sample = () => {
    if (props.paused) return;
    const now = Date.now();
    const cutoff = now - (windowMs + sampleMs * 4);
    const point = props.dataPoint;
    if (point !== null && Number.isFinite(point)) {
      pushOrUpdateSample(data, now, point, cutoff);
      liveValue.value = point;
    } else {
      // Prune expired points even while the current sensor reading is absent.
      while (data.length > 0 && data[0].time < cutoff) data.shift();
      liveValue.value = null;
    }
    updateSummary(now);
    dirty = true;
  };

  const renderFrame = (now: number, force = false) => {
    if (!force && minStepMs > 0 && !dirty && now - lastDrawAt < minStepMs) return;
    dirty = false;
    lastDrawAt = now;
    timeScale.domain([now - windowMs, now]);

    // Temporarily push a synthetic point at "now" so the line reaches the
    // right edge between samples without copying the whole array each frame.
    const livePoint = props.dataPoint;
    const hasLivePoint = livePoint !== null && Number.isFinite(livePoint);
    const appended =
      !props.paused &&
      hasLivePoint &&
      data.length > 0 &&
      data[data.length - 1].time < now - 8;
    if (appended) data.push({ time: now, value: livePoint });

    if (data.length >= 2) {
      const plotted = decimatePoints(data, maxVertices);
      linePath.attr("d", line(plotted));
      areaPath.attr("d", area(plotted));

      const last = plotted[plotted.length - 1];
      const lx = timeScale(last.time);
      const ly = valueScale(last.value);
      if (lx >= 0 && lx <= width) {
        head.style("display", null).attr("cx", lx).attr("cy", ly);
        headHalo.style("display", null).attr("cx", lx).attr("cy", ly);
      } else {
        head.style("display", "none");
        headHalo.style("display", "none");
      }
    } else {
      linePath.attr("d", null);
      areaPath.attr("d", null);
      head.style("display", "none");
      headHalo.style("display", "none");
    }

    if (appended) data.pop();
    renderXAxis(now);
  };

  const render = () => renderFrame(Date.now());
  renderAt = (now: number) => renderFrame(now, true);

  const showHover = (event: MouseEvent) => {
    if (data.length === 0) return;
    const [rawX] = d3.pointer(event, hitRect.node() as SVGRectElement);
    const mx = Math.max(0, Math.min(width, rawX));
    const targetTime = timeScale.invert(mx).getTime();
    const pt = nearestPoint(data, targetTime);
    if (!pt) return;
    const px = timeScale(pt.time);
    if (px < 0 || px > width) {
      hoverG.style("display", "none");
      return;
    }
    const py = valueScale(pt.value);
    hoverG.style("display", null);
    hoverLine.attr("x1", px).attr("x2", px);
    hoverDot.attr("cx", px).attr("cy", py);
    const unitSuffix = props.unit ? (props.unit === "%" ? "%" : ` ${props.unit}`) : "";
    const valStr = `${pt.value.toFixed(props.decimals)}${unitSuffix}`;
    const timeStr = formatHoverTime(pt.time);
    tipTime.text(timeStr);
    tipVal.text(valStr);
    const boxW = Math.max(76, Math.max(timeStr.length, valStr.length) * 6.8 + 14);
    tipBox.attr("width", boxW);
    const tx = px + boxW + 10 > width ? Math.max(2, px - boxW - 8) : px + 8;
    const ty = Math.max(4, Math.min(height - 36, py - 16));
    tipG.attr("transform", `translate(${tx}, ${ty})`);
  };

  hitRect
    .on("mousemove", showHover)
    .on("mouseleave", () => {
      hoverG.style("display", "none");
    });

  if (props.paused) {
    const fallback =
      props.dataPoint !== null && Number.isFinite(props.dataPoint) ? props.dataPoint : null;
    liveValue.value = data.length > 0 ? data[data.length - 1].value : fallback;
    updateSummary(anchorNow);
    renderFrame(anchorNow, true);
  } else {
    sample();
    renderFrame(Date.now(), true);
    sampleTimerId = window.setInterval(sample, sampleMs);
    loop = frameLoop(svgRef.value!, render);
  }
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
    props.unit,
  ],
  () => draw(),
);

watch(
  () => props.paused,
  (paused) => {
    if (paused) {
      frozenAt = Date.now();
      loop?.stop();
      loop = null;
      if (sampleTimerId !== null) clearInterval(sampleTimerId);
      sampleTimerId = null;
      renderAt?.(frozenAt);
    } else {
      frozenAt = null;
      draw();
    }
  },
);

onUnmounted(() => {
  unmounted = true;
  teardown();
});
</script>

<template>
  <div class="realtime-line-wrapper">
    <div class="rt-header">
      <span v-if="statsText" class="rt-stats">{{ statsText }}</span>
      <div
        class="rt-readout"
        :class="`usage-${band}`"
        :title="`Utilisation: ${band}`"
      >
        <span class="rt-pulse"></span>
        <span class="rt-value">{{ formattedLive }}</span>
        <span v-if="liveValue !== null" class="rt-unit">{{ unit }}</span>
      </div>
    </div>
    <div class="chart-canvas" ref="resizeRef">
      <svg ref="svgRef"></svg>
    </div>
  </div>
</template>

<style scoped>
.realtime-line-wrapper {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  min-height: 180px;
}
.rt-header {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  flex-wrap: wrap;
  column-gap: 0.45rem;
  row-gap: 0.15rem;
  padding: 0.45rem 0.75rem 0.1rem;
}
.chart-canvas {
  position: relative;
  flex: 1 1 auto;
  width: 100%;
  min-height: 132px;
}
.chart-canvas svg {
  height: 100%;
  width: 100%;
  display: block;
  overflow: visible;
}

.rt-readout {
  color: var(--usage-tone);
  margin-left: auto;
  display: inline-flex;
  align-items: baseline;
  gap: 0.4rem;
  font-family: "Lato", system-ui, sans-serif;
  font-weight: 200;
  font-size: 1.35rem;
  line-height: 1;
  letter-spacing: -0.01em;
  white-space: nowrap;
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
  font-size: 0.68rem;
  font-weight: 400;
  opacity: 0.7;
  letter-spacing: 0.06em;
}
.rt-stats {
  pointer-events: none;
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9.5px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
  letter-spacing: 0.03em;
  white-space: nowrap;
}

:deep(.crosshair-line) {
  stroke: var(--text-muted);
  stroke-width: 1;
  stroke-dasharray: 2 3;
  opacity: 0.75;
}
:deep(.crosshair-tip rect) {
  fill: var(--bg-surface);
  stroke: var(--border-default);
  stroke-width: 1;
  opacity: 0.96;
}
:deep(.crosshair-tip .tip-time) {
  fill: var(--text-muted);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 9px;
}
:deep(.crosshair-tip .tip-val) {
  fill: var(--text-primary);
  font-family: "IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 10px;
  font-weight: 600;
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
</style>
